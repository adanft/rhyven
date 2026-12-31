# Developing Rhyven

This page is about changing the source. For running and configuring it, see
[USAGE.md](USAGE.md).

Read [AGENTS.md](../AGENTS.md) first. It carries the rules this codebase is
held to, and it is the authority — where this page and AGENTS.md disagree,
AGENTS.md wins and this page is the bug.

---

## Contents

- [The shape of it](#the-shape-of-it)
- [Building and the gate](#building-and-the-gate)
- [The source tree](#the-source-tree)
- [The three runtimes](#the-three-runtimes)
- [The event loop](#the-event-loop)
- [Render pacing](#render-pacing)
- [Workers](#workers)
- [FFI](#ffi)
- [Adding a bar module](#adding-a-bar-module)
- [Testing](#testing)
- [Scripts and probes](#scripts-and-probes)
- [Known gaps](#known-gaps)

---

## The shape of it

Rhyven is one binary, no dependencies, ~133,000 lines of Rust across `src/`,
roughly a third of which is inline tests.

```toml
# Cargo.toml, in full
[dependencies]
```

That empty table is the constraint everything else follows from. There is no
toolkit, no async runtime, no serde, no `libc` crate. Every OS and C-library
boundary is a hand-written `extern "C"` block, and every protocol table is
hand-maintained and checked by a test.

Four process shapes, and the choice of which hosts what is `runtime`'s
concern, never a feature's:

| Shape | Command | Lives |
| --- | --- | --- |
| Resident service | `rhyven` | The whole session |
| Overlay session | `rhyven launcher`, and the rest | One invocation |
| Window | `rhyven files` | Until its window is closed |
| Lock session | `rhyven lock` | As long as the screen is covered |

`src/main.rs` (215 lines) is the entire dispatch. `src/cli.rs` (428) parses.

---

## Building and the gate

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

All four, before completing any change. There is no justfile, no Makefile, no
cargo alias, and no CI config in the tree — the four commands above are the
gate.

For lifecycle or rendering changes, add a bounded live check from a real
Wayland session:

```sh
if timeout 5s cargo run --quiet; then
  exit 0                       # dismissed normally
else
  test "$?" -eq 124            # expected: still alive after five seconds
fi
```

Exit code `124` is success **only** because `timeout` stopped a still-running
process. Anything else is a startup or runtime failure.

### `build.rs`

56 lines, one job: compile `src/platform/icon/png_rows.c` and link it
statically.

1. `cargo:rerun-if-changed=src/platform/icon/png_rows.c`
2. `pkg-config --cflags libpng` — panics if pkg-config or libpng is missing
3. `$CC` (default `cc`) with `-std=c11 -fPIC -c` → `$OUT_DIR/png_rows.o`
4. `$AR` (default `ar`) `crs` → `librhyven_png_rows.a`
5. `cargo:rustc-link-search=native` + `cargo:rustc-link-lib=static`

`CC` and `AR` are overridable through the environment (`build.rs:5`).

This is the only C file compiled into the crate. `vendor/_pam_types.h` and
`vendor/wp-init-flags.h` are ABI references held for tests to check against;
they are not compiled.

---

## The source tree

| Path | Lines | What it owns |
| --- | --- | --- |
| `src/platform/` | 61,968 | Every OS and C-library adapter. Technical ownership boundary |
| `src/features/` | 76,509 | Model, policy, pure layout. One directory per behaviour |
| `src/runtime/` | 39,446 | The three process shapes and the session machinery they share |
| `src/render.rs` | 4,069 | EGL / wayland-egl / GLESv2. Consumes UI primitives, mutates no state |
| `src/shared/ui/` | 4,503 | Pure geometry and style. No Wayland, no GL |
| `src/theme/` | 1,716 | Palettes, metrics, and the catalogue file parser |
| `src/cli.rs` + `src/main.rs` | 917 | Parse and dispatch |

The heaviest files, so you know where the weight is:

```
13,417  src/runtime/resident/mod.rs
 8,820  src/features/controlcenter/scene.rs
 7,615  src/features/controlcenter/runtime.rs
 4,841  src/features/controlcenter/model.rs
 4,241  src/features/bar/layout.rs
 4,143  src/platform/icon/decode.rs
 4,069  src/render.rs
 3,878  src/runtime/overlay/session.rs
```

### `src/platform/` — 78 modules, flat

Only six are private (`cairo`, `descriptor`, `desktop_lists`,
`screenshot_notification`, `settings`, `terminal`), and `machine_writes` is
`#[cfg(test)]`-gated (`platform/mod.rs:37`).

| Group | Modules |
| --- | --- |
| Wayland and graphics ABI | `wayland`, `xkb`, `cairo`, `font` |
| Linux syscall ABI | `descriptor` (open flags, `set_nonblocking`), `timer` (timerfd/poll), `wake` (eventfd), `directory_watch` (inotify), `process`, `secure_dir`, `state_dir` |
| Bus and services | `system_bus`, `gvariant`, `gio`, `glib_context`, `logind`, `system_services`, `tray_watcher`, `dbusmenu`, `secret_agent`, `bluetooth*`, `network*`, `wifi` |
| Media and decode | `icon/` (`mod`, `decode`, `theme`, `bmp`, `png_rows.c`), `wallpaper`, `screenshot`, `wireplumber`, `audio` |
| Files | `files` (listings, previews), `file_ops` (every change), `trash`, `archive` (`bsdtar`), `details`, `drives` (GIO volume monitor), `places`, `names`, `thumbnail`, `uri`, `file_manager1` |
| Default applications | `default_apps`, `terminal`, `desktop_lists` |
| Workers | `audio_worker`, `backlight_worker`, `hyprland_snapshot_worker`, `icon_worker`, `system_services_worker`, `tray_worker`, `wallpaper_worker` |
| Everything else | `log`, `retry` (`ServiceRetry` backoff), `preferences`, `local_time`, `pam`, `control`, `notification_ipc` |

Each worker pairs with a non-worker sibling. The sibling knows the domain; the
worker only knows how to get off the thread and back.

### `src/features/` — one directory per behaviour

| Dir | Lines | |
| --- | --- | --- |
| `controlcenter/` | 25,023 | `model` / `scene` / `runtime` / `prompt` / `scan` / `worker` |
| `notifications/` | 10,566 | D-Bus server, state machine, card/toast/center layout, markup |
| `bar/` | 7,705 | `config` (TOML), `layout` (pure geometry), `model` (value types), `modules/` (15 files) |
| `files/` | 7,921 | File manager window: `model`, `layout`, `scene`, `runtime`, and one module for each thing done in it |
| `settings/` | 6,012 | Settings panel, with the default applications in `app_list` |
| `traymenu/` | 2,963 | DBusMenu popup |
| `wallpaper/` | 2,862 | Gallery overlay |
| `launcher/` | 2,319 | XDG desktop entries |
| `screenshot/` | 2,127 | Capture overlay |
| `lockscreen/` | 2,280 | Lock model, layout, scene, and `[session]` config |
| `themeselector/` | 1,774 | |
| `powermenu/` | 1,698 | |
| `pairing/` | 1,326 | BlueZ pairing dialog |

Named for the behaviour, never the technology. The pairing dialog is
`pairing/`, not `bluetooth/`.

Nothing in `features/bar/` reads a clock, a socket, or a file. That is the
functional-core line, and it is the one worth defending hardest when adding
code here.

### `src/shared/ui/`

`control, field, glyph, grid, image, input, modal, motion, pill, role,
rounded_rect, scroll, seam, stance, text/{edit,model,shaped}, toggle, volume`.

`seam.rs` is 26 lines and is the single owner of the hairline every bar-opened
surface hangs under the bar's end. Three separate consumers each pin it with a
test of their own — a copy in each is what once put them twenty-one pixels
apart.

---

## The three runtimes

### Resident — `src/runtime/resident/`

- Entry: `main.rs` → `features::notifications::service::run()` →
  `runtime::resident::run()` (`resident/mod.rs:1015`).
- `struct ResidentRuntime` (`resident/mod.rs:533`), roughly 200 fields.
- Files: `mod.rs` (13,165 — the loop and notifications), `bar.rs` (2,529 — bar
  hosting), `wallpaper.rs` (709), `lock.rs` (499 — the lock supervisor).

Owns one Wayland display and registry, one GLib main context, one `SystemBus`,
the Hyprland IPC event stream and snapshot worker, `NotificationState` and its
store worker, the toast column, the notification-panel IPC host, the pairing surface
and BlueZ agent, one `LayerSurface` per output for the bar, wallpaper surfaces,
the tray watcher and host, an `IconWorker` and `IconCache`, the audio /
backlight / services workers, three `PacedTimer`s, logind and the idle
notification, lock-child supervision, a theme directory watch, and a bar value
width cache.

**It never forks.** It holds a display, GPU contexts and threads, so it cannot.
To lock, it *spawns* `rhyven lock` as a child (`resident/lock.rs`) and passes
`--ready-fd`. That is the reason the lock supervisor lives here and nowhere
closer to the lock.

### Overlay — `src/runtime/overlay/`

- Entry: `main.rs::run_overlay_for` → `platform::control::acquire`; on
  `Acquire::Owner`, the feature's `run(control)` builds an `OverlaySession<F>`
  and calls `run()` (`overlay/session.rs:505`); loop in `event_loop`
  (`session.rs:743`).
- The contract is `trait OverlayFeature: 'static` (`session.rs:100`).
  - Required: `resized`, `handle_input`, `scene`, `panel_bounds`.
  - Defaulted: `is_modal` (true), `hovered_cursor`, `field_text_size`,
    `take_clipboard_intent`, `clipboard_completed`, `clipboard_changed`, `drag_moved`, `drag_left`, `drag_released`, `drag_ended`, `start_background`,
    `overlay_unmapped`, `background_{active,polling,fd,ready}`,
    `poll_background`, `cancel_background`, `prepare_sources`, `sources_ready`.

Each overlay owns its own display, registry, compositor, layer shell, seat,
pointer and keyboard; its own clipboard (`wl_data_device_manager` is
feature-local — an absent global just disables copy and paste);
`hyprland_focus_grab_manager_v1` when modal; `wp_viewporter` and
`wp_fractional_scale_v1`; one `wl_surface` and `zwlr_layer_surface_v1`; its own
`RenderPacing`, `Renderer`, `IconWorker` and `IconCache`; a `SessionPump`; and
a `ControlServer`.

**A window is the same session with another role.** `OverlaySession::window(feature,
WindowSpec)` hosts the same `OverlayFeature` on an `xdg_toplevel`. Everything that
differs lives in `overlay/role.rs`: the global it needs, the objects that give the
surface its role, and how a configure is acknowledged and sized. A window has no
control slot, returns `false` from `is_modal`, and answers `shows_caret` honestly,
because it stays open and must not repaint for a caret nobody can see.

**It shares no runtime state with the resident.** Separate process, separate
bus connection. Two consequences you will meet:

- The control center registers its **own** NetworkManager secret agent — it
  exists to answer a passphrase prompt only that panel can put on screen.
- The bar passes `bar_bottom` and `anchor_x` on the **command line**
  (`cli::Command::ControlCenter`). A panel cannot look up the bar's height, and
  a constant copied into the panel became wrong the first time a file changed a
  margin.

### Lock — `src/runtime/lock/`

- Entry: `runtime::lock::run(ready_fd)` (`lock/mod.rs:44`), called directly
  from `main.rs` — **not** through `run_overlay`.
- `struct LockSession` (`lock/session.rs:206`), loop at `session.rs:356`, poll
  at `:975`.

**The ordering in `run()` is the design**, documented at `lock/mod.rs:29`:

1. `ServiceName::detect()` then `Authenticator::spawn(service)` — the PAM
   checker fork, before *anything* is opened or connected.
2. `Guard::claim()` — an advisory `flock`, after the fork so the claim dies
   with this process.
3. Connect Wayland and `ext_session_lock_v1`.
4. Read the account identity over the bus, only once the screen is covered.

Everything else can only follow that. The guard is advisory only — the real
authority is the compositor answering a second `lock` with `finished`
(`guard.rs:12`).

It shares with the overlay **exactly four modules**, and `overlay/mod.rs:1`
says so in as many words: `overlay::input` (keyboard and repeat),
`overlay::pump` (the poll transaction), `overlay::pacing` (render eligibility),
`overlay::registry` (`Bound<T>`). It shares no layer-shell lifecycle, takes no
focus grab, has no `panel_bounds`, no clipboard, no control socket, and cannot
be dismissed. A lock surface has its own role — the reasons an overlay exists
are the reasons a lock must not be one.

---

## The event loop

There are **two** implementations, deliberately not shared. Both keep the same
rule: never blocking `wl_display_dispatch`, never busy polling, never a worker
thread driving the display.

### Resident — `src/runtime/resident/mod.rs`

Split across two methods so the descriptor set can be assembled between them:

**`prepare_wayland` (`mod.rs:2772`)**

```rust
loop {
    wl_display_dispatch_pending();
    if wl_display_prepare_read() == 0 { break }
}
wl_display_flush();   // errno != 11 (EAGAIN) => cancel_read, error out
```

**`finish_wayland(revents)` (`mod.rs:2796`)**

| revents | Action |
| --- | --- |
| `POLLERR \| POLLHUP \| POLLNVAL` | `cancel_read`, error |
| `POLLIN` | `read_events` → `dispatch_pending` → `try_render` |
| anything else | `cancel_read` |

The descriptor set is built inline in `run` (`mod.rs:1347`),
`Vec::with_capacity(28)` at `mod.rs:1375`, each source recording an
`Option<usize>` index so its revents can be found again. In order: the Wayland
fd, the expiry `TimerFd`, the clock and stats `PacedTimer`s, the backlight
worker, the audio events fd, the audio worker, the GLib `plan.fds()`, the
notification IPC sockets, the Hyprland event stream, the Hyprland snapshot
worker, and the wallpaper / tray / store / services / icon workers, the lock
child's ready pipe, and the theme directory watch.

`poll` is at `mod.rs:1537`; `EINTR` drops the GLib plan and continues.

**The timeout is the interesting part.** `bounded_timeout(plan.timeout())`
(`mod.rs:1890`) folds `-1` (infinite) against every soft deadline the runtime
holds: motion remaining, frame-recovery remaining, toast arrival, departure,
countdown and opening, center opening, `prompt_deadline`, `link_wakeup`,
`lock_wakeup`, theme and wallpaper settle, wallpaper crossfade, seven
`ServiceRetry::remaining` calls, `timerless_expiry_remaining`, and the two
`PacedTimer::remaining`s.

Motion is capped to `motion::FRAME` — one frame, not the whole animation. Add a
new soft deadline and you must add it here, or the loop sleeps through it.

Turn instrumentation: `TURN_PHASES = 5` (`mod.rs:118`), `RENDER_TARGETS`
(`:125`), and `note_phase` (`:4527`), which subtracts render time from the
enclosing stretch so the clauses actually sum to the turn.

### Overlay and lock — `src/runtime/overlay/pump.rs`

156 lines, and it owns the whole transaction: `SessionPump::wait(display,
sources)`. Same shape — dispatch until `prepare_read` succeeds (`pump.rs:64`),
flush with the EAGAIN exception (`:77`), build `[wayland, timer, ...sources]`,
blocking `poll(..., -1)` (`:101`), `cancel_read` on **every** early exit
(`:80`, `:106`, `:117`, `:132`), `read_events` and `dispatch_pending` only on
`POLLIN`.

`MAX_EXTRA_SOURCES = 11` (`pump.rs:10`), enforced and pinned by a test at
`pump.rs:139`.

The difference from the resident: deadlines are **armed on the pump's own
timerfd** rather than passed as a poll timeout. `SessionPump::arm_after(delay)`
(`pump.rs:47`). The overlay computes the deadline in `event_loop`
(`session.rs:743`) as the minimum of `input.next_deadline()`,
`next_icon_theme_check`, a 25 ms background tick, and then
`bounded_deadline(...)` (`session.rs:215`) — where **a feature may only shorten
the wait, never lengthen it**. The lock arms at `lock/session.rs:949`.

`SessionPump::across_suspend()` (`pump.rs:38`) uses `CLOCK_BOOTTIME`. The lock
uses it (`lock/session.rs:367`); overlays use `CLOCK_MONOTONIC`.

### timerfd

`src/platform/timer.rs` is the only module with `timerfd_create`,
`timerfd_settime` and `poll` FFI (`#[link(name = "c")]`, `timer.rs:46`).
`CLOCK_MONOTONIC = 1`, `CLOCK_BOOTTIME = 7`.

`src/runtime/paced_timer.rs` wraps it for the resident's recurring cadences.
Its whole point is that **the cadence survives losing the descriptor**:
`remaining(now)` returns `None` while a descriptor exists — it wakes the poll
itself — and `Some(min(work_owed, retry_attempt))` when it does not, which is
what `bounded_timeout` folds in. `ensure` re-opens under `ServiceRetry` backoff
and arms it at the moment already recorded (`paced_timer.rs:88`).

---

## Render pacing

One owner for all three runtimes: `src/runtime/overlay/pacing.rs`.

```rust
can_render(w, h) == dirty && frame_ready && w > 0 && h > 0   // pacing.rs:22
```

| Transition | Effect |
| --- | --- |
| `mark_dirty` | `dirty = true` |
| `mark_frame_submitted` | `frame_ready = false` |
| `accept_frame_completion` | `frame_ready = true` |
| `mark_render_succeeded` | `dirty = false` |
| `reset` | both back to defaults |

`LayerSurface::can_render()` (`layer_surface.rs:73`) adds `!surface.is_null()
&& self.configured`.

`prepare_frame` in `layer_surface.rs` is the **single render preparation point**. It
returns `FramePrep::Skip` when it cannot render or has no physical size,
`RendererLost` when `Renderer::new` fails, and otherwise `Ready { width,
height }`. Its `arm_frame` helper submits a `wl_surface.frame` callback only
when none is pending, recording `frame_submitted_at` for its recovery allowance.

At most one pending callback is enforced two ways:

- `retire_frame(callback)` (`layer_surface.rs:135`) ignores foreign callbacks.
- Bounded recovery: `FRAME_STARVATION_THRESHOLD = 150 ms`;
  `frame_recovery_deadline` feeds `bounded_timeout`. Recovery admits one extra
  commit while **retaining** the original callback, clears the recovery deadline,
  and never requests another callback until `done`. Workspace updates share this
  same allowance, rather than cancelling the callback. See MOTOR-05 below.

Layout stays in **logical** coordinates. `render` converts to physical using
the active integer output scale, and applies that scale to buffer dimensions,
primitives, radii, borders and antialias softness *together*. Shaders output
premultiplied alpha so anti-aliased edges composite without halos.

---

## Workers

### Compositor and audio snapshots

`platform/hyprland_ipc.rs` owns the Hyprland wire format. Its private `json` reader
validates the entire reply before exposing typed, object-local fields. It bounds
input to 1 MiB, nesting to 32 levels and values to 65,536; strings preserve
whitespace and decode escapes, including Unicode surrogate pairs. Do not replace
this boundary with key or brace splitting: workspace names are arbitrary text,
and Hyprland 0.57 added nested addresses while making non-numbered workspace ids
optional. The bar still lists only numbered workspaces. Other focus addresses
trigger reconciliation rather than inventing a numeric focus. Window opens and
moves invalidate occupancy even without a focus change.

Request sockets and discovery probes connect nonblockingly. Each request shares
one two-second deadline across writing and reading; partial progress never renews
it. A full accept backlog fails admission instead of blocking the event loop.

Native audio has two independent invalidations: `mixer-api::changed` for levels
and `default-nodes-api::changed` for endpoint selection. Both subscriptions belong
to the session and are disconnected before callback data is released. The native
regression uses a private silent PipeWire peer and an unenabled local plugin,
never the user's default devices.

### The wake channel

`src/platform/wake.rs` — `WakeChannel` (`wake.rs:37`) is the **only** module
with `eventfd` FFI. Its module doc records that it replaced nine hand-rolled
copies.

Three methods, and each is the way it is for a reason:

- `as_raw_fd()` — the loop polls it, borrowed rather than owned.
- `signal()` — one 8-byte write, takes `&self`, callable from any thread,
  failure ignored.
- `drain()` — **one** read, not a loop. Without `EFD_SEMAPHORE` a single read
  zeroes the accumulated counter.

`new()` takes `CLOEXEC | NONBLOCK` from `platform::descriptor` rather than
spelling the flags again.

### The shape every worker has

Canonical example, `src/platform/icon_worker.rs`:

```rust
pub struct IconWorker {
    jobs:      Option<SyncSender<IconRequest>>,   // bounded, JOB_CAPACITY = 16
    results:   Option<Receiver<DecodedIcon>>,     // bounded, RESULT_CAPACITY = 8
    wake:      Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    thread:    Option<JoinHandle<()>>,
}
```

- Threads are named: `rhyven-icon`, `rhyven-tray`, `rhyven-audio`,
  `rhyven-system-services`.
- `submit()` is `try_send` → `Admission::{Accepted, Full, Closed}`
  (`icon_worker.rs:47`). **It never blocks the loop.**
- `drain()` calls `wake.drain()` **first**, then `try_recv` to exhaustion
  (`icon_worker.rs:93`).
- `shutdown()` drops the job sender, sets `cancelled`, drops the result
  receiver, joins. `Drop` calls it (`icon_worker.rs:110`).

Two channel shapes: an mpsc `sync_channel` (icon, tray, services) or an
`Arc<Mutex<Option<T>>>` latest-value slot with `Thread::unpark` (audio). The
services worker is a hybrid — `SyncSender` in, `Mutex` out.

Twelve files hold a `WakeChannel`: the seven `platform/*_worker.rs`, plus
`notification_store.rs`, `wallpaper.rs`, `features/controlcenter/worker.rs` and
`features/traymenu/worker.rs`.

### Bounded helpers and final shutdown (MOTOR-01)

The resident and overlay sessions attempt normal cleanup, including the latest
notification history, but give final teardown **three seconds total**. After
that, `platform::shutdown::ExitDeadline` calls `_exit(70)` in this process only.
The last unpersisted history may be lost. It never signals Hyprland, the session
lock or applications launched by the user. This is process containment, **not**
safe cancellation of a thread inside a filesystem call or native decoder.

The runtime keeps a deadline owner as its **last field**: it remains armed after
the runtime's `Drop` body, through worker and native field destructors. The
resident entry point retains a copy through signal-source cleanup too. Arming is
idempotent and cannot renew the budget. Its single dormant monitor blocks on a
channel during normal operation; it does not poll or alter live reading cadence.
Overlay startup fails closed if that monitor cannot be created after the feature
has already acquired workers. PAM and polkit retain their separate policies.

`platform::process::Helpers` handles `pactl`, `nmcli` and `brightnessctl`:

| Owner | Lifetime and failure policy |
|---|---|
| Audio/backlight worker | One pool per worker, shared cancellation with its mailbox; no replacement worker on helper timeout |
| Control-center worker | One pool across snapshots and action batches; cancellation stops helper admission/capture |
| Resident/control-center audio subscription | Pool survives subscription reconnects; dropping a subscription never waits |
| Notification store | One active **or** retired writer; service loss cancels admission but retains the handle, not a detached writer per recovery |
| Icon, wallpaper, tray, services and other runtime workers | Existing cooperative stop/join, contained by the runtime's final process deadline if native work does not return |

Each helper pool admits at most four live/retired children. Output capture uses
nonblocking pipes, no reader thread, one absolute execution deadline and a byte
cap. Queries retain their existing limits; verbose audio lists allow 1 MiB and
750 ms, audio writes 750 ms, and open/saved-network joins 15 seconds. Cleanup adds
at most 25 ms of polling: a child still pending after SIGKILL occupies a custody
slot and is checked again before the next admission. No detached reaper or new
worker is created to escape that limit. Admission resumes when reaping succeeds.

The group leader is not reaped before capture reaches EOF, so an inherited pipe
cannot make cleanup signal a recycled PGID. A writer that escapes the group can
still hold its pipe, but cannot hold up a reader thread: the pipe closes at the
deadline. Direct helper children also receive a parent-death signal. This is not
a cgroup sandbox and does not guarantee termination of escaped descendants.

A blocked retired history writer prevents a replacement writer. Notification
service recovery still works in memory; persistence can resume at a subsequent
service recovery after that writer finishes, or on resident restart. Ordinary
shutdown still joins and saves the latest snapshot. No thread is forcibly killed
or replaced while it may still be using native objects or the history file.

Limits are userspace waiting budgets, not real-time kernel guarantees:
`Command::spawn`/exec and filesystem syscalls can themselves stall. The final
process deadline contains teardown, not arbitrary startup or live dispatch work
(MOTOR-02 remains separate). The screenshot capture subprocess has its own
helper implementation and is not migrated by this change; the power menu's
one-shot action and independently launched applications also retain their owners.

Regression coverage uses controlled time, harmless child fixtures, and isolated
test processes with blocked saves/destructors; it does not stop the desktop or
prove the Hyprland/GPU freeze fixed. Rollback is this work unit as a whole: helper
ownership and its call-site plumbing must be reverted together.

### Audio preparation and radio actions (MOTOR-02)

Audio subscription preparation no longer runs a readiness wait on the graphical
thread. `Session::start_on` returns pending; the resident and control center keep
driving their own GLib context, and `AudioEvents::drain` checks progress without
iterating that context recursively. Native objects stay on their original thread.

| Boundary | Policy |
|---|---|
| Native audio preparation | One 1500 ms deadline timerfd, removed on readiness or failure; no periodic readiness timer |
| Audio fallback | Retire the native watch and disconnect its callbacks before starting the bounded `pactl` subscription |
| Subscription loss | Retry no sooner than five seconds later; the control center includes that deadline in its next wake |
| Worker audio reads | `Session::start` still waits on its private context, off the graphical thread |
| Bar Wi-Fi/Bluetooth clicks | Ordered actions on the existing `SystemServicesWorker`; eight waiting in the runtime, one queued and one executing in the worker |
| Overload | Reject and log the extra click; never block input or replace an admitted toggle |
| Bus loss | Clear waiting actions, invalidate the worker epoch, and reject obsolete snapshots by generation |

The worker resolves each toggle against the daemon's current value, then reads
the resulting state. Completion and service signals reconcile the bar through
the existing snapshot path; workers never mutate UI state. An in-flight native
call cannot be undone, but an old completion cannot restore retired state.
Shutdown retains MOTOR-01's cancellation and process-level containment.

Tests use gated radio backends, explicit times, and a subprocess whose
`PIPEWIRE_REMOTE` names a private Unix socket that sends no replies. They cover
pending native startup, timeout retirement, context reuse, backpressure, ordered
toggles, cancellation, stale replies, and retry scheduling without touching real
audio or radios. They do not validate graphical responsiveness on a physical GPU
or establish that the compositor freeze is fixed. No UI layout, update cadence,
or audio command-mailbox policy changes here; the latter remains MOTOR-03.

Rollback is this work unit's audio preparation API and both callers, plus the
radio worker protocol and resident queue together. Native constructors and
helper spawn still depend on the OS; removing explicit waits is not a real-time
guarantee for every syscall or library call.

### Audio intent and reconnect recovery (MOTOR-03)

The audio mailbox coalesces **absolute fields per endpoint**, not operations.
Output volume/mute and input volume/mute are four independent optional fields.
Only a newer value for the same field replaces an older one; a snapshot request
cannot erase pending writes. This merge applies both to the worker's single slot
and to the runtime's deferred slot when nonblocking admission is rejected.

- A mute click sends the new value already painted by the UI. Two pending clicks
  therefore restore the original value instead of turning into one toggle.
- A wheel step includes `muted = false`. A later mute preserves the pending
  volume, while a later wheel step explicitly unmutes again.
- One worker executes writes and reads back authoritative state. Only the latest
  generation, intent and connection epoch may replace optimistic UI state; backend
  refusal reconciles to the reading rather than pretending the write succeeded.
  Service events received during writes coalesce into one trailing read after the
  latest completion: a change after its query must not be lost while the UI awaits
  that reply. This is event-driven reconciliation, not another polling cadence.
- Connection loss clears the outstanding-write gate and deferred demand, and
  advances the worker epoch without waiting. Queued old work and old replies are
  discarded. Before servicing a new epoch, the worker resets its own thread-local
  native session, including cached absence, so reconnect does not reuse a dead core.

There is still one executing request, one fixed-size worker mailbox, one deferred
runtime request, and one result slot. No worker, periodic read, or UI cadence was
added. Epoch checks also run after native preparation and between fallback writes;
an already issued native call or helper command cannot be undone.

Regression tests first reproduced lost input/output commands and refresh inhibition
after losing a connection during a write. Controlled backends cover mute parity,
wheel bursts, all short field interleavings, contended admission, stale work/results,
owner-thread cache reset, and authoritative reconciliation after refusal. Audio
writes in these tests are simulated or recorded, never sent to the user's devices.
Graphical/service-restart validation remains separate; unit tests do not establish
physical GPU reliability or measured latency. Rollback this work unit's request
type, mailbox merge, epoch/cache reset, setters and resident call sites together.

### Cairo image row bounds (MOTOR-04)

`platform::cairo::ImageSurface` retains its immutable allocation height.
`rows(height)` accepts a prefix, including zero rows from a nonempty image,
but rejects negative heights and positive excess before constructing a slice.
Empty backing images, invalid strides and error surfaces are rejected. Byte
length arithmetic checks both overflow and Rust's `isize::MAX` slice limit.

Text and icon consumers keep their existing API, pixel format and conversion
policies; the allocation bound belongs only to the Cairo wrapper. Tests cover
exact/prefix/excess rows, empty images, padded alpha strides, arithmetic limits,
and rejection through both consumers. Excess-row tests are run only after the
guard is in place: reproducing an out-of-allocation Rust slice is itself undefined
behavior, not a safe way to obtain a failing test. Rollback this row-bound unit
and its regression tests together; no Wayland/EGL lifecycle changes are involved.

### Bounded frame recovery under occlusion (MOTOR-05)

An unanswered frame callback is not proof of compositor failure. Core Wayland
recommends withholding it for fully obscured surfaces; destroying a local proxy
does not cancel its server resource. Replacing callbacks every 150 ms, or on every
workspace update, therefore bypassed pacing and could accumulate server callbacks.

The existing responsiveness mitigation remains, **bounded to one extra commit per
pending callback**. Timeout and interactive workspace updates share that budget.
The extra commit retains the original callback and does not restart its deadline.
Further updates keep the model dirty but cannot redraw or schedule more recovery
wakeups. Real `done` restores normal pacing, allowing the accumulated current state
and geometry to be drawn. Configure, scale changes and repeated invalidations do
not replenish the allowance. Surface teardown retains its normal cleanup.

This applies to existing layer-surface recovery users (bar, wallpaper); overlay
and lock pacing, sampling cadences, pixel format and UI layout
are unchanged. If a broken compositor **never** supplies `done`, the extra commit
is the end of this workaround, not a promise of continued rendering. Any stronger
Hyprland-specific recovery needs evidence rather than another repeating timeout.

Run the controlled wire-peer regression with:

```sh
cargo test withheld_wire_frames_bound_commits
```

It uses real libwayland client proxies on a private socket pair. Before the fix,
100 dirty updates with withheld callbacks produced 100 commits. Afterward both
timeout and interactive paths produce at most two commits and one outstanding
callback, stop scheduling recovery deadlines, and resume when the peer sends
`done`. Pure tests also cover the shared budget and updated geometry on completion.
The peer models frame resources; it is not a compositor and does not attach pixel
buffers or exercise EGL, GPU drivers, physical hotplug or actual visibility.
Physical Hyprland/NVIDIA validation was done on 2026-10-08 at 97dd11f. The resident
ran in a live session while a fullscreen window covered the bar, and workspaces were
switched under it and back. When the window left fullscreen, the bar showed the
current workspace and time, and the log reported no errors. Nested-compositor smoke
remains pending. Neither this regression nor that run establishes the cause or
resolution of the reported freeze.

Rollback the layer-surface recovery/arming change, workspace admission call sites,
wire fixture and regression tests as one unit. No protocol ABI or dependency changed.

### Session-owned EGL and effective swap interval (MOTOR-06)

Each resident, overlay, lock and polkit runtime owns one lazy `render::EglSession`
for its Wayland connection, holding one initialized `EGLDisplay`, one shared
OpenGL ES 2 `EGLContext`, and the session's shared GL programs, `FontRasterizer`,
and texture caches. Renderers retain owner-thread `Rc` leases and own only their
`EGLSurface`, `wl_egl_window`, and visible-image cache pins (reference-counted
across surfaces so a bar or toast never evicts textures still visible on sibling
wallpaper surfaces). Once a wallpaper texture is pinned in that shared GPU
cache, the resident releases its decoded CPU RGBA buffer and draws subsequent
outputs and crossfade frames via `ImageData::GpuCached`, scheduling one final
settled frame when a fade finishes so the leaving texture unpins, and
automatically re-decoding if all outputs retire and evict the shared texture.
At startup, the resident pins glibc's `M_MMAP_THRESHOLD` to 1 MiB
(`src/platform/memory.rs`) so subsequent wallpaper switches also `munmap(2)`
their decoded RGBA buffers instead of trapping them inside `rhyven-wallpaper`'s
thread arena. Shader attribute/uniform locations are cached once per linked
program, raw tray-icon pixmaps reuse content-hashed GPU textures, text runs
evict via bounded LRU instead of flushing all 128 cached textures, and
`eglSwapInterval` is configured once per created `EGLSurface`. Closing a panel or removing the last output drops only its
surface, **not** the shared context or display. Polkit's startup probe also keeps
that display and shared context initialized for the subsequent dialog, while
`render_transient` retires cached text keys immediately (including on render
error or non-positive dimensions) so echo-on authentication text never lingers
in session state. Because the shared context outlives individual surfaces,
driver-level context loss (`EGL_CONTEXT_LOST`) is not recovered by per-surface
renderer recreation and requires restarting the process.

The destruction order is:

1. On `Renderer::drop`, release the surface's image pins and, while its
   `EGLSurface` is still live, bind the shared context to drain any pending
   retired/invalidated GL textures.
2. Unbind; destroy that renderer's `EGLSurface`, then its `wl_egl_window`.
3. Retire the associated Wayland surface through its existing runtime path.
4. After all renderer leases are gone, drop CPU-side caches and the font
   rasterizer, unbind the session, call `eglDestroyContext` once, call
   `eglTerminate` once, then `eglReleaseThread`, before `wl_display_disconnect`.

An initialized display remains owned even if API/configuration/context startup
fails. Shutdown is idempotent and rejects outstanding renderer leases. The lock's
drop path now also covers early returns, releasing graphics and local proxies
before disconnecting; it never adds an unlock request. Its existing unlock policy
and `finish` transaction are unchanged.

**Native failures:** a failed unbind gets one `eglReleaseThread` fallback. If both
fail, EGL says thread bindings are unknown; continuing to free their Wayland
objects is unsafe. Failed child destruction or final termination/thread release
is likewise diagnosed and contained by `_exit(70)` of this process, before further
native destruction. This can happen during surface retirement, not just final
shutdown. It neither signals other processes nor unlocks a failed lock, and may
lose the resident's latest unpersisted history. It is not a timeout on a driver
call; existing process shutdown deadlines retain their separate role.

**Swap policy:** preserve the previously selected alpha/ES2 config, query its
`EGL_MIN_SWAP_INTERVAL` and `EGL_MAX_SWAP_INTERVAL`, reject failed/invalid queries,
and request the effective clamped interval explicitly. Zero is used when that
config allows it; otherwise its minimum is logged and used, retaining existing
compatibility rather than silently assuming zero. This does not search for a
different pixel config. Even a successful zero interval is **not** a nonblocking
guarantee: buffer availability and driver synchronization can still block swap.
No pacing, sampling, UI or pixel-format changes are part of this work unit.

`cargo test render::egl` injects only the native lifetime boundary. It covers
startup failures/retries, multiple renderer leases, 100 zero-surface churn cycles,
ordered child/session release, connection identity, swap limits, native failures
and process containment in subprocesses. These tests do not run EGL on the user's
display. Physical Hyprland/NVIDIA validation on 2026-10-08 at 97dd11f covered three
runtimes.

- **Overlays:** the launcher, screenshot, wallpaper, power menu and control center each
  ran for five seconds and rendered. Each logged only the swap interval
  (`bounds=0..=1 requested=0`), with no EGL failure and no `_exit(70)`.
- **Resident:** it started, then shut down on SIGTERM, logging "6 surface unmaps in
  1ms" and `success=true`.
- **Lock:** it covered the session and showed the account portrait. It rejected a
  wrong password and unlocked on the right one, exiting 0.

That run covered the outputs already connected and was not a soak. It did not exercise
hotplug or output retirement. Those, along with nested-compositor startup, remain
pending when no disposable compositor is available.
Simulated order is not evidence that a driver releases resources correctly or that
the freeze is fixed.

Rollback the session owner, renderer construction/cleanup, runtime owner fields
and shutdown wiring (including the lock drop path), containment entrypoint and
their tests together. No new library or Rust crate is introduced. Semantics were
checked against the Khronos references for [termination](https://registry.khronos.org/EGL/sdk/docs/man/html/eglTerminate.xhtml),
[thread release](https://registry.khronos.org/EGL/sdk/docs/man/html/eglReleaseThread.xhtml)
and [swap interval](https://registry.khronos.org/EGL/sdk/docs/man/html/eglSwapInterval.xhtml).

### Network throughput uses observation time (MOTOR-07)

The stats timer still runs every second. `NetworkTraffic::sample()` timestamps
the actual counter reading instead of accepting the timer's intended interval.
Rates use the difference between consecutive observation timestamps: a delayed
two-second reading divides by two seconds, and a 750 ms reading by 750 ms.
Unchanged throughput still requests no redraw; hidden modules still skip sampling.

The timestamp comes from Linux `CLOCK_BOOTTIME` through `platform::timer`, so it
includes suspend and does not depend on logind or wall-clock corrections. After
resume, the first rate is the average over the whole interval, including sleep;
the next sample naturally covers only the new interval. There is no arbitrary
long-gap cutoff or extra wakeup. An interface change, unavailable counters or
counter reset keeps the existing fresh-baseline behavior. A failed clock read,
equal timestamp or clock regression yields no rate rather than inventing one.

Deterministic tests cover early/late ticks, suspend-sized gaps, timestamp failures,
interface/route loss and counter resets. A native clock smoke checks availability
and monotonic order; it does not suspend the machine or generate network traffic.
Rollback the sampler timestamp, BOOTTIME accessor and no-argument runtime call
together with their tests; no timer cadence or rendering lifecycle is changed.

### Measurement before optimization (MOTOR-08)

[PERFORMANCE.md](PERFORMANCE.md) records the release idle pilot, its environment,
active-workload profiles and final placement-controlled round. MOTOR-08 is closed
as the agreed bounded investigation, with no demonstrated runtime optimization
retained. The document separates unvalidated output/driver work from that closure;
it does not claim a before/after improvement or that the historical freeze is fixed.

### Generation tags, concretely

The request struct carries a `u64` the **main thread** owns and increments. The
worker copies it into the result verbatim. The main thread drops any result
whose tag is not the current one.

- Types: `IconRequest { key, generation }` (`icon_worker.rs:36`),
  `TraySnapshotRequest/Result { generation, .. }` (`tray_worker.rs:12`),
  `system_services_worker::{Demand, Result}` (`:11`), and
  `AudioSnapshotDemand { generation, connection_epoch, intent, request }`
  (`audio_worker.rs:9`) — three tags, not one.
- Counters live on the runtime: `backlight_generation`, `tray_generation`,
  `services_generation`, `audio_generation`, incremented with
  `wrapping_add(1)` at submission (`resident/bar.rs:727, 963, 1008, 1072,
  1109`).
- Discard sites: `resident/bar.rs:814` (backlight), `:1037` (services), `:1188`
  (audio — checks `generation` **and** `intent`), `:1219` (tray).
- Icons go through `icon_worker::result_is_current(&request, generation)`
  (`icon_worker.rs:264`) against `IconCache::{begin_request, complete_request}`
  (`runtime/icon_cache.rs:93`), which holds a `HashMap<IconBitmapKey, u64>` of
  in-flight generations.

**If you add a worker, add its tag.** A result that arrives after the question
changed is not a late answer, it is a wrong one.

---

## FFI

### `#[link]` blocks

Each is a bare `#[link(name = "...")] unsafe extern
"C" { ... }`, one per library, grouped at the top of the module.

| Library | Owner |
| --- | --- |
| `wayland-client` | `platform/wayland.rs:160` |
| `EGL`, `wayland-egl`, `GLESv2` | `render.rs:78, 114, 121` |
| `pangocairo-1.0`, `pango-1.0` | `platform/font.rs:231, 234` |
| `cairo` | `platform/cairo.rs:29` |
| `xkbcommon` | `platform/xkb.rs:82` |
| `pam` | `platform/pam.rs:149` |
| `polkit-agent-1`, `polkit-gobject-1` | `platform/polkit/ffi.rs`; [backend contract](authentication-backend.md) |
| `c` (timerfd, poll) | `platform/timer.rs:46` |
| `wireplumber-0.5` | `platform/wireplumber.rs:103` |
| `png16`, `rsvg-2`, `turbojpeg`, `webp` | `platform/icon/decode.rs:66, 94, 109, 140` |
| `gio-2.0` | `platform/gio.rs:25` |
| `glib-2.0`, `gobject-2.0` | see [Known gaps](#known-gaps) — no single owner |

A further 25 files declare `unsafe extern "C"` **without** `#[link]`, relying
on libc or transitive linkage: `wake.rs`, `descriptor.rs`, `gvariant.rs`,
`system_bus.rs`, `local_time.rs`, `process.rs`, `secure_dir.rs`,
`directory_watch.rs`, `clipboard.rs`, `control.rs`, `glib_context.rs`,
`notification_ipc.rs`, `hyprland_ipc.rs`, `screenshot.rs`, `secret_agent.rs`,
`tray_watcher.rs`, `wifi.rs`, `audio.rs`, `bluetooth_agent.rs`,
`features/notifications/dbus.rs`, and `runtime/lock/guard.rs` (`flock`, plus a
nested `fork`/`waitpid`/`kill`/`pause`/`_exit` block at `guard.rs:329`). The
`runtime/*` occurrences are almost entirely callback definitions, not imports.

### SAFETY comments

642 `// SAFETY:` lines, 64 `/// # Safety` sections. The convention actually in
use:

- `// SAFETY:` sits immediately above the `unsafe { ... }` expression, on the
  same statement, and states **the invariant that makes the call sound** — not
  what the call does.

  ```rust
  // SAFETY: timerfd_create has no pointer arguments and returns an owned
  // descriptor.                                              (timer.rs:80)

  // SAFETY: 'counter' is eight initialized bytes, and the descriptor is this
  // channel's own nonblocking eventfd, which is open for as long as '&self'
  // is.                                                       (wake.rs:88)
  ```

- `/// # Safety` goes on `pub(crate) unsafe fn` declarations and states the
  **caller's** obligation (`layer_surface.rs:88, 107, 119, 144, 179`;
  `pump.rs:55`).
- Where one `prepare_read` transaction has several exits, **each `cancel_read`
  gets its own SAFETY line** (`pump.rs:76, 79, 105, 116, 131`).
- C strings use the `c"..."` literal form throughout.
- `wake.rs:31` is worth reading as the model: it argues that *owning* the
  descriptor is what makes the unsafe blocks provable rather than merely
  asserted.

### Rules that are not negotiable

- Never panic or `expect` in an `extern "C"` callback. Mark the app unavailable
  or stop cleanly.
- Close every descriptor a Wayland protocol transfers, `wl_keyboard.keymap`
  included.
- Verify hand-maintained opcodes, signatures and interface versions against the
  upstream protocol XML before changing them. Where the XML is vendored under
  `protocols/`, a test does this and **fails rather than skips**.
- Bind globals at `min(advertised, supported)`, handle
  `wl_registry.global_remove`, and destroy dependent proxies only after
  removal.
- One role per `wl_surface`, for its whole lifetime.
- Configure layer-surface properties before the initial null-buffer commit, and
  never attach a buffer before the first `configure` is acknowledged.

---

## Adding a bar module

The single most useful trace in this document. The bar splits four ways:
`model.rs` is value types, `modules/*.rs` is pure presentation policy,
`layout.rs` is placement that knows nothing about meaning, and `config.rs` is
names and arrangement.

### 1. `src/features/bar/model.rs`

- Add a variant to `enum ModuleId` (`model.rs:71`). All are unit except
  `Tray(usize)`, which carries a runtime-assigned handle.
- Add it to `ModuleId::is_control()` (`model.rs:120`). This is a `!matches!`
  list of the *readings*. **Omitting it makes your module a control** — hover
  highlight, pointer cursor, press dispatch.
- Optionally `starts_island(id)` (`model.rs:205`, currently `Date | Clock`) to
  open its own plate by default, and `floats_free(id)` (`model.rs:226`,
  currently `Tray(_) | PowerProfile | ControlCenter`) to have nothing drawn
  under it. Both are only defaults — a file's `bare` list or bracket groups
  override them.

Constructors: `ModuleContent::glyph(id, glyph, tint)` (`model.rs:278`),
`::valued(id, glyph, value, tint)` (`:295`), `::workspaces(pills)` (`:318`),
plus `.with_badge(bool)` and `.with_bitmap_slot()`. `ModuleTint` has seven
variants: `Normal | Muted | Warning | Danger | Accent | Engaged | Calm`.

### 2. `src/features/bar/modules/<name>.rs`

One pure function taking its reading as an argument. The whole of
`modules/clock.rs`:

```rust
const GLYPH_CLOCK: &str = "\u{f1442}";

pub(crate) fn clock(formatted: &str) -> ModuleContent {
    ModuleContent::valued(ModuleId::Clock, GLYPH_CLOCK, formatted, ModuleTint::Normal)
}
```

Modules sharing a rule share a file: `load.rs` holds `processor` and `ram`,
`audio.rs` holds `sound` and `microphone`. Shared helper:
`modules::ramp_glyph(&[&str; 9], percentage)` (`modules/mod.rs:47`).

### 3. `src/features/bar/modules/mod.rs`

Add `mod <name>;` (alphabetical, lines 14–28) and `pub(crate) use
<name>::<fn>;` (lines 30–44).

### 4. `src/features/bar/config.rs`

- Add `("your-name", Self::Fixed(ModuleId::Yours))` to `Slot::NAMES`
  (`config.rs:40`). **The array length is in the type** — `const NAMES:
  [(&'static str, Self); 18]` — so bump the 18.
- Add the arm to `Slot::holds()` (`config.rs:72`), an exhaustive `matches!` of
  `(wanted, id)` pairs. **Without it the name parses but `arrange` never picks
  your module out of the pool, and it silently never appears.** This is the
  step that bites.

`parse` and `arrange` need no change. `MAX_BYTES = 4096`, `MAX_ENTRIES = 64`.

### 5. `src/features/bar/layout.rs` — only if the shape is unusual

| Function | Line | What it decides |
| --- | --- | --- |
| `glyph_slot_width` | 1165 | `TRAY_ICON_SIZE` for bitmap slots, `FLANK_SLOT_WIDTH` for `ControlCenter \| PowerProfile \| WindowTitle`, else `MODULE_GLYPH_WIDTH` |
| `glyph_size` | 1183 | `FLANK_GLYPH_SIZE` vs `LABEL_SIZE` |
| `reading_width` | 1198 | Measured width when present, else a char-count bootstrap |
| `Spacing::gap_between` | 1206 | Tray-to-tray pairs get half spacing |
| `Spacing::module_width_within` | 1238 | The width-constrained path; only `Workspaces` shrinks today |
| `breaks_run` / `module_islands` | 971 / 1018 | Where plates open |
| `tint_color` | 1284 | The one `ModuleTint` → `Color` map; already exhaustive |

Paint is `draw_module` (`layout.rs:1062`), called from `BarLayout::scene`
(`:759`), which emits shapes, text, and `bitmap_slots: Vec<(ModuleId, Rect)>`
for host-filled images.

Hit-testing is `hit` (`:888`) → `BarIntent`, `hover` (`:901`) → `BarZone`,
`module_at` (`:915`), `module_geometry_at` (`:925`). These walk the same placed
rows the paint does, so an ordinary module needs nothing here.

### 6. `src/runtime/resident/bar.rs` — data and behaviour

- Push into the pool in `bar_modules(workspaces)` (`resident/bar.rs:1880`).
  Pool order does not matter — `arrange` picks by slot. Use
  `pool.extend(option.map(bar_modules::yours))` when the hardware may be
  absent: **absence means no module, not a dashed one.**
- If the reading needs sampling, gate it in `advance_stats`
  (`resident/bar.rs:680`) behind `self.bar_config.shows(ModuleId::Yours)`. A
  gated sampler is skipped whole, previous-sample state included.
- If it is a control, add arms to `press_bar_module` (`:1489` — the match is
  exhaustive, so the compiler will find you), the secondary press (`:1252`),
  and scroll routing (`:1343`).
- Readings with `width: None` are shaped once by `measure_bar_values`
  (`:1976`), cached in `bar_value_widths: HashMap<(String, FontWeight), f32>`
  (`resident/mod.rs:692`) and stamped back onto `ModuleReading.width` at
  `:1945`, so render, press and hover all budget identically.

Render entry is `render_bar(index)` (`:2066`) → `bar_layout` (`:2052`),
`bar_colors` (`:2063`), `recover_stale_frame`, `prepare_frame`, then
`layout.scene(...)` (`:2115`).

### 7. Docs and tests

- [USAGE.md](USAGE.md#the-eighteen-modules) and the README both list the module
  names. AGENTS.md's "Current scope" describes the file grammar.
- Tests you will trip:
  `features/bar/model.rs::readings_are_not_controls_and_everything_else_is`
  (`model.rs:378` — two exhaustive arrays), and the `config.rs` tests around
  `Slot::NAMES`.

**Minimum files touched:** `model.rs`, `modules/<new>.rs`, `modules/mod.rs`,
`config.rs`, `runtime/resident/bar.rs`, plus the docs. Add `layout.rs` only if
the shape is unusual.

---

## Testing

**Everything is an inline `#[cfg(test)] mod tests`.** There is no `tests/`
directory and no integration-test target. `examples/wayland_input_injector.rs`
(1,101 lines) is the only Rust outside `src/`.

```
2,246  #[test] in src/          # rg -o '#\[test\]' src --no-filename | wc -l
  1,116  features/
    612  platform/
    377  runtime/
     76  shared/
     27  render.rs
     23  theme/
     15  cli.rs
```

Those numbers are a sense of scale, not a contract — they are stale the moment
somebody adds a test. The command beside them is the part worth keeping.

158 files carry a `mod tests`. There is exactly one `#[should_panic]`, and it
is load-bearing — see below.

### The seams worth knowing

**1. Protocol XML against the hand-written tables** — `platform/wayland.rs`.
The XML is `include_str!`ed from `protocols/`, so the check runs everywhere
rather than only where wayland-protocols happens to be installed.

- `metadata_messages(&wl_interface)` (`:1702`) reads the C `wl_message` arrays
  into `(name, signature)` pairs; `protocol_messages(XML, interface)` parses
  the XML. The comparison is the **ordered list**, because opcodes are
  positions.
- `session_lock_protocol_metadata_matches_the_vendored_xml` (`:1734`) — three
  interfaces, asserting name, `version == 1`, and full message lists.
- `session_lock_wrappers_send_the_opcodes_the_tables_name` (`:1761`) — indexes
  the tables *by the constants the wrappers marshal*.
- `idle_notify_*` equivalents at `:1806` and `:1826` (`version == 2`).
- `an_interface_missing_from_the_vendored_xml_fails_the_check` (`:1861`) — the
  one `#[should_panic]`, guarding against a silently-empty comparison. Do not
  delete it.
- Argument-order tests at `:1868`, `:1850`, `:1888`.

`grep -l '_OPCODE'` returns `wayland.rs` alone, and it should stay that way.

**2. Deterministic time** — no injected clock trait. `ResidentRuntime::now()`
is `self.started.elapsed()` (`resident/mod.rs:5301`) over a `started: Instant`
field, and tests rewind it directly:

```rust
runtime.started = Instant::now() - motion::SHORT * 4;      // mod.rs:9523
runtime.hypr_retry_at = Instant::now() - Duration::from_millis(1);
```

Wall clock is pinned by `const TEST_WALL_CLOCK: u64 = 1_700_000_000`
(`mod.rs:8736`). Pure timing policy is tested with plain `Duration` arithmetic
and no clock at all — see `paced_timer.rs`, `layer_surface.rs`,
`lock/clock.rs::until_next_minute`, `input_timing.rs`.

**3. Synthetic proxies** — `ResidentRuntime.synthetic_proxies: bool`
(`mod.rs:1010`) behind `uses_synthetic_proxies()`, which is `#[cfg(test)]`
returning the field and `#[cfg(not(test))]` returning a constant `false`
(`mod.rs:5305`). Surfaces are built from `NonNull::dangling()`
(`synthetic_toast_surface()`, `:8742`), and every `destroy` /
`cancel_pending_frame` / `recover_stale_frame` takes a `synthetic: bool` that
skips the `proxy_destroy`. Effects that would reach the compositor are diverted
into vectors like `bar_buffer_scale_requests` (`resident/bar.rs:1787`).

**4. Machine-write recording** — `platform/machine_writes.rs`, declared
`#[cfg(test)]` at `platform/mod.rs:37`. A `thread_local! RefCell<Vec<String>>`
with `record(line)` and `taken()`. Under `cfg(test)` every mutating shell-out
(`pactl`, `brightnessctl`, `nmcli`) records the line it *would* have run
instead of running it. Reads stay real. Per-thread is per-test, since the
harness gives each `#[test]` its own thread.

**5. The wake probe** — `platform::wake::probe::{is_woken, woken_within}`
(`wake.rs:117`), `#[cfg(test)]`. It exists because `drain()` clears the wake
*and* takes the result in one call, so asserting only on the result passes
against a worker that never signals.

**6. Injectable readers** — narrow, caller-owned closures at exactly the
volatile boundaries, and nowhere else:
`AudioSnapshotWorker::with_reader(Box<dyn Fn(AudioSnapshotDemand) ->
AudioState + Send>)` (`audio_worker.rs:84`),
`BacklightSnapshotWorker::with_test_executor` (`backlight_worker.rs:62`),
`HyprlandSnapshotWorker::with_test_requester`
(`hyprland_snapshot_worker.rs:135`), `TrayWorker`'s `SnapshotReader`
(`tray_worker.rs:31`), `process::output_until_with_reader` (`process.rs:359`).

**7. Live smoke** — `smoke.sh` (261 lines) runs bounded scenarios against a
real compositor that unit tests cannot reach: a bus name already held, an
unwritable state directory, output hotplug via `hyprctl output create`. It
deliberately does **not** compare pixels.

### What to write

Add focused unit tests for pure UI and layout behaviour — that is what the
functional core is for. Add nested-compositor tests before relying on hotplug,
global-removal, or scaling behaviour in a release.

---

## Scripts and probes

None of `scripts/` is wired into the build.

| Script | Lines | |
| --- | --- | --- |
| `control-center-sweep.sh` | 3,817 | Drives the whole control center on a real screen, screenshots every step, and asserts on pixels and palette rather than frame-diffing |
| `resource-sweep.sh` | 675 | Per-surface cost measurement |
| `sample-proc.py` | 135 | Samples `/proc` accounting at a cadence; shared by both sweeps |
| `step-cost.py` | 135 | Slices a sampler CSV by a sweep's timeline TSV |
| `sweep-probe.py` | 682 | Decodes `grim` frames and reads the resolved theme, so a sweep can assert instead of diff |
| `shutdown-freeze-probe.py` | 443 | External evidence harness for the resident-shutdown Hyprland freeze; preflight-only unless given `--signal` |
| `test_shutdown_freeze_probe.py` | 209 | Tests target selection, identity validation, command deadlines, and probe classification |

Run `python3 scripts/shutdown-freeze-probe.py` first: it prints the exact
resident and current Hyprland identities, prerequisites, and private artifact
directory without sending a signal. Only run it again with `--signal` from a
session with TTY/SSH recovery access. It never attaches to, kills, or restarts
Hyprland: GDB accepts only a numeric PID, not the race-safe pidfd the probe uses
for Rhyven. Revalidate the PID and start time recorded in `summary.json` before
a manual debugger capture. Nested tests do not cover physical NVIDIA/DRM/KMS.

Runtime probes:

- `RHYVEN_LOG_LEVEL=debug` raises the log level.
- `RHYVEN_TIMING_IMAGE=<path>` makes the icon decoder emit bounded timing
  records for that image to stderr — event names, counts, microsecond
  durations, never image content.
- `RHYVEN_WALLPAPERS_DIR`, `RHYVEN_DIRECTORY` override discovery roots.
- `RHYVEN_BMP_CORPUS`, `RHYVEN_LINK_SAMPLE`, and the `RHYVEN_TEST_*` variables
  are test fixtures.

---

## Known gaps

Honest ones, current as of this writing. Each is a real hole, not a style
preference.

**1. Two protocols are hand-written with no XML to check them against.**
`protocols/` vendors only `ext-idle-notify-v1.xml` and
`ext-session-lock-v1.xml`. `zwlr-layer-shell-v1` and `hyprland-focus-grab-v1`
tables are covered only by argument-order tests
(`wayland.rs:1888`) — not by a comparison against upstream. The layer shell is
what every surface in this shell is built on, so this is the widest gap in the
tree. Vendoring its XML and extending `metadata_messages` would close it.

**2. GLib, GObject and GIO have no single owner.** `gobject-2.0` is `#[link]`ed
from five files (`settings.rs`, `font.rs`, `wireplumber.rs`,
`icon/decode.rs`, `gio.rs`), `glib-2.0` from four, `gio-2.0` from four.
AGENTS.md names an owner for wayland, font, cairo, xkb, pam, descriptor, timer,
wake, gvariant and logind, and assigns none for these. The code reflects that
gap rather than violating a rule — but it is the one C boundary here without
the ownership the others have.

**3. AGENTS.md contradicts itself about Fontconfig and FreeType.** The
module-boundaries bullet says `font.rs` "is the only module that knows
Fontconfig/FreeType/Pango/PangoCairo". There is no Fontconfig or FreeType
symbol anywhere in this tree — no `#[link]`, no `Fc*`, no `FT_*`. The
constraints paragraph at the top of AGENTS.md already says so ("Fontconfig and
FreeType are named nowhere in this tree") and is the accurate one. The bullet
should be corrected.

**4. `render.rs` is a C boundary that the boundary list does not name.** It is
the only file with `#[link]` blocks for `EGL`, `wayland-egl` and `GLESv2`, and
it appears in AGENTS.md only under "Render contract", not under "Module
boundaries" where the other ABI owners are listed.

**5. `src/platform/icon/png_rows.c` is not mentioned in AGENTS.md.** One C file
is compiled into this crate and linked statically by `build.rs`, and the
constraints section does not say so.

**6. Nothing automated exercises the lock's Wayland lifecycle.** Its decisions
are covered by unit tests over pure functions, and it has been run by hand
against a live compositor — but `smoke.sh` does not touch it, so a regression
in how it maps its surfaces would reach a release. This is the gap worth
closing first, because `ext-session-lock-v1` forbids a compositor from
unlocking when its client dies: a lock that fails to map is a session locked
with nothing left to unlock it.
