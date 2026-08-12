# Status Bar Functionality Plan

## Decision And Scope

Wayface provides a status bar with workspaces, a centered clock, and two clusters of readings. A module is added only when it has a stated purpose, not because other bars ship one.

The bar exists first to make the notification center reachable. Everything else it shows is there because the space is already reserved and the surface already exists.

**The module row.** The right side began as a single hard-coded notification indicator. It is now a row of `ModuleContent` values — a glyph, an optional reading, a tint, and an identity — placed by `bar/layout` without that file knowing what any of them mean. Per-module presentation (glyph, formatting, thresholds) lives in `bar/modules`; what a press does lives in the runtime. Adding a module touches neither geometry nor input routing.

Modules are split by what they are, not by where they fit. The **left cluster**, after the workspace pills, reports on this machine's own load: processor, memory, power profile. The **right cluster**, anchored to the edge, reports on everything the machine talks to: network throughput, network link, Bluetooth, sound, backlight, battery, microphone, notifications, date.

Hover names a module by identity rather than row position, so it survives a neighbour disappearing. The rightmost module is always drawn however narrow the bar gets — it is the notification indicator, and an unreachable one is a worse failure than one drawn tight against the clock.

**Absent hardware contributes no module.** A desktop has no backlight and no battery; a machine may have no Bluetooth adapter, no power-profiles daemon, and no default route. None of those is a fault, and drawing an empty battery for a machine on mains would mislead rather than inform.

### Where each reading comes from

| Source | Readings | Why |
|---|---|---|
| Hyprland event socket | workspaces, focus, urgency | Already event-driven; no polling. |
| `timerfd`, one minute | clock, date | One conversion feeds both, so they cannot drift apart. |
| `timerfd`, one second | processor, memory, network throughput | Counters, not events — the kernel publishes values to read. The only genuine polling in the bar. |
| `pactl subscribe` | sound, microphone | A long-lived child whose stdout joins the poll set. |
| System bus signals | power profile, network link, Bluetooth | `PropertiesChanged` through the runtime's existing GMainContext. |
| sysfs, on the one-second tick | backlight, battery | No event source, and both change slowly. |

Every sampled reading is stored at display precision, so a sample landing on the same value reports no change and skips the redraw. An idle machine wakes every second and repaints nothing.

**The tray is not built.** A `StatusNotifierItem` host is a protocol subsystem rather than a module — it owns item registration, per-item icon pixmaps, and a `com.canonical.dbusmenu` client for the popup menus. It is listed here as unbuilt rather than left out, because leaving it unlisted would imply the bar is finished.

One bar is presented per live output. This matches every bar users already run, and it is the only arrangement where the clock and the notification indicator are reachable from whichever screen the pointer is on. The alternative — a single bar that follows focus — was rejected: a bar that moves between screens as focus changes is worse than no bar.

The bar runs inside the resident `wayface` process rather than as a separate command. That is not an optimization detail: it is why the notification indicator can call the center's toggle directly, with no IPC hop, no second D-Bus name, and no possibility of the bar and the center disagreeing about whether the center is open.

The implementation remains Rust 2024 with no third-party Rust crates. Bar surfaces are `zwlr_layer_shell_v1` surfaces owned by the same runtime that owns the toast and center surfaces, and they reuse its `LayerSurface` and shared `poll` cycle. Layer-shell absence disables the bar and nothing else.

## What The Bar Replaces

The notification runtime currently spawns `hyprctl -j monitors` as a child process every two seconds to learn which monitor has focus, and carries a bounded reap state machine to keep a killed child from stalling the poll loop.

Hyprland already publishes that information on an event socket. Adopting it for the bar removes the periodic child process entirely and makes focus changes immediate instead of up to two seconds late. The workspace module and the existing toast placement then read from one source rather than two.

This is a required outcome of the bar work, not an optional cleanup: running an event socket and a polling child for the same facts would leave two answers that can disagree.

## Target Architecture

```text
Hyprland event socket / timerfd / Wayland input / notification state
                    -> mutate Bars (workspaces, clock, indicator)
                    -> bounded Wayland effects on the shared runtime owner
                    -> derived bar scene, one per output
```

Toast, center, and every bar surface are deliberately owned by **one** runtime type (`ToastRuntime` in `src/runtime/notifications.rs`) and dispatched through **one** Wayland listener table per event kind: one `layer_listener` and one `frame_listener` for the whole process, not one per surface kind. A callback resolves which owned surface a raw proxy belongs to — `self.toast`, `self.center`, or `self.bars.find_layer(...)` — and acts on that one. This is not an oversight; it is what `proportional-architecture`'s core rule asks for: *one event-loop owner holds mutable session state*. Splitting bar surface lifecycle into an independently-owned type would require a second `extern "C"` callback or a dispatch tag threaded through the existing one — real surgery on working `unsafe` FFI code to solve a naming/organization problem, not a coupling problem. That trade was rejected.

| Module | Contract and ownership | Must not own |
|---|---|---|
| `bar/model` | Value types for workspace identity, occupancy, focus, clock fields, and indicator state. | Sockets, proxies, clocks, or rendering. |
| `bar/layout` | Pure bar geometry: module placement, workspace pills, clock text, indicator bounds, and hit testing. | State mutation, fonts, or surfaces. |
| `runtime/bar` | The `Bars` collection: which outputs have a bar, the clock string, and workspace values, plus their pure derivation (`tick_clock`, `adopt_workspaces`, `workspaces_for`). Every mutator reports whether anything changed, so the caller knows when to redraw. | Wayland proxy creation/destruction, socket I/O, or rendering. |
| `platform/hyprland_ipc` | Hyprland's request and event sockets, bounded line parsing, reconnection, and idempotent teardown. | Policy, presentation, or workspace ordering decisions. |
| `platform/local_time` | Wall-clock seconds converted to local calendar fields through the system's timezone database. | Formatting policy, timers, or state. |
| `runtime/notifications` (`ToastRuntime`) | The one event-loop owner: Wayland connection, the shared layer/frame listeners for toast, center, and every bar surface, the Hyprland sockets (their reply feeds both bar workspaces and toast placement — one source, not two), the clock timer, and bar surface lifecycle (create/destroy/render/press). | A second event loop, or hidden policy split across untracked owners. |

The bar composes its own primitives. It does not share the notification card: a bar module and a notification card have nothing in common beyond both being drawn.

**Two things this plan originally got wrong**, found while trying to act on this table:

- It described a `bar/state` module with `BarState`/`BarAction`/`BarEffect`/a reducer. That was never built, and building it would not remove real coupling: workspace and clock mutation already reports change through plain return values (`Bars::tick_clock`, `Bars::adopt_workspaces`), which is the same information a reducer would carry, without a parallel action enum to keep in sync with Wayland's actual event shapes.
- It described `runtime/bar` as owning surface lifecycle independently of the notification runtime. It cannot, for the FFI reason above, without duplicating unsafe callback wiring. `runtime/bar` owns bar *state*; `runtime/notifications` is, correctly, the one place all three surface kinds' lifecycles live.

The behaviour the roadmap promises is delivered and tested. `ToastRuntime`'s name undersells what it owns, but its shape is the one this codebase's own architecture requires.

## Contract And Invariants

| Area | Required invariant |
|---|---|
| Surfaces | Exactly one bar surface per live named output. An output that appears gains a bar; one that disappears loses its bar, its buffers, and its pending work, with no stale proxy left behind. |
| Exclusive zone | Each bar reserves its own height so maximized windows do not sit underneath it. A bar that cannot reserve its zone is still drawn; overlap is a worse failure than absence only when it is silent. |
| Event socket | Read `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket2.sock`, falling back to `/tmp/hypr/$SIGNATURE`. Lines are `EVENT>>DATA\n`. Parse only the allowlisted events; ignore every other line without diagnostics. |
| Bounded ingress | Cap the accumulated read buffer and the length of any single line. A line longer than the cap is discarded up to its terminator rather than grown. The socket is a local compositor, but a bounded parser costs nothing and an unbounded one is a latent stall. |
| Reconnection | A closed or failed event socket disables workspace presentation, retries on a bounded backoff, and never blocks the poll loop. Hyprland restarting must not require restarting Wayface. |
| No polling | Once the event socket is connected, no periodic child process may be spawned for compositor state. Initial state comes from one request on `.socket.sock`; every later change comes from an event. |
| Absent compositor | Without `HYPRLAND_INSTANCE_SIGNATURE`, or with an unreachable socket, the workspace module is empty and the clock and indicator are unaffected. The bar degrades one module, never all three. |
| Clock | Convert wall-clock seconds to local fields through the system timezone database. Redraw is scheduled to the next minute boundary, not on a one-second tick: a bar that wakes sixty times a minute to draw the same digits is a defect. |
| Indicator | The indicator reflects authoritative notification state, never a copy of it. Because bar and center share one process and one state, they cannot disagree. |
| Input | A bar surface accepts pointer input over its modules. Presses resolve through pure hit testing to an intent; the reducer decides the effect. |

## Product Policies

### Workspaces

- Show the workspaces of the output the bar belongs to, in ascending id order.
- Show a workspace when it exists, whether or not it has windows. An empty workspace that the compositor keeps is still somewhere the user can go.
- Exactly one workspace per output is focused. Focus is a presentation state, not a separate list.
- A press activates that workspace through a single dispatch request on `.socket.sock`. The bar never manipulates windows, only switches workspaces.
- Special workspaces are not shown. They are a compositor mechanism, and displaying them invites the user to click something whose behavior is not a plain switch.

### Clock

- One fixed format: 24-hour `HH:MM`. There is no configuration surface, matching the notification feature's decision not to grow one.
- Seconds are not displayed. Displaying them forces a redraw every second for information nobody reads off a bar.
- The date is not displayed. The bar has one clock module, and a second field would make the center module's width depend on locale text.

### Notification indicator

- A press toggles the notification center, which is the reason the bar exists.
- The indicator has three states, and each one answers a question the user would otherwise have to open the center to answer: idle, unread history present, and do-not-disturb enabled.
- Do-not-disturb takes precedence over unread. A user who silenced notifications needs to see that first.
- The indicator shows no count. A number invites reading it precisely, and precision here has no use that the center does not serve better.

## Lifecycle And Performance Requirements

- Startup creates bar state, connects the Hyprland sockets, requests initial workspace state, arms the clock timer, and creates one surface per live output.
- The event socket, the clock timer, and every bar surface join the existing Wayland/timerfd/GLib poll cycle. The bar adds no second loop and no thread.
- Each bar surface acknowledges its initial configure before its first buffer, keeps at most one frame callback, and renders only when dirty and frame-ready.
- Redraw is driven by state change, not by time. The clock is the only timed source, and it wakes once per minute.
- Output removal cancels only that output's work. Layer-shell loss disables every bar without touching notification protocol state.
- Shutdown unregisters sockets and timers, unmaps surfaces, releases renderer resources, and is idempotent.

## Feature Roadmap

### 1. Surfaces And Clock

**Scope:** one layer-shell bar per live output with a reserved exclusive zone, output add and remove handling, the local-time adapter, and the clock module.

**Non-goals:** workspaces, the notification indicator, and any input handling.

**Acceptance criteria:** a bar appears on every live output and disappears with it, leaving no stale proxy; maximized windows do not overlap a bar; the clock shows local time and redraws once per minute at the boundary; a scale change rebuilds geometry and buffers.

### 2. Hyprland Event Socket

**Scope:** the request and event sockets, bounded line parsing, the allowlisted event set, initial state, reconnection with backoff, and removal of the periodic `hyprctl` child from notification placement.

**Non-goals:** workspace presentation and workspace input.

**Acceptance criteria:** focus changes are observed without a child process; a malformed, oversized, or unknown line is ignored without affecting later lines; a socket that closes reconnects without restarting Wayface; an absent signature disables only compositor-sourced state.

### 3. Workspaces And Indicator

**Scope:** workspace presentation and activation, the notification indicator and its three states, and bar pointer input.

**Non-goals:** window lists, per-workspace icons, and drag interactions.

**Acceptance criteria:** each bar shows its own output's workspaces in id order with exactly one focused; a press switches workspace through one dispatch; a press on the indicator toggles the center; the indicator reflects do-not-disturb ahead of unread; a press on empty bar space is inert.

## Test Strategy

| Layer | Required coverage |
|---|---|
| Model and layout | Workspace ordering and focus derivation, module placement across bar widths, clock field formatting including midnight and single-digit hours, indicator state precedence, and hit testing that leaves empty space inert. |
| Reducer | Workspace add, remove, rename, focus change, and out-of-order events; indicator transitions; and idempotent repeats of every action. |
| Event parsing | `EVENT>>DATA` splitting, partial lines split across reads, oversized lines, unknown events, empty payloads, and payloads with embedded separators. |
| Local time | Conversion at known epochs, timezone offsets, and the next-minute boundary calculation across an hour and a day rollover. |
| Runtime | Output add and remove, exclusive-zone reservation, socket reconnection backoff, one-frame-callback discipline, and that no child process is spawned once the socket is connected. |
| Manual Hyprland proof | Verify bars on every monitor, no window overlap, workspace switching by click, the clock advancing on the minute, the indicator states, and that a Hyprland restart recovers the workspace module. Automated tests do not substitute for this proof. |

## Pre-Implementation Decisions

- [x] Scope: workspaces, clock, and notification indicator only. A module is added only with a stated purpose.
- [x] Topology: one bar per live output, not a single bar following focus.
- [x] Process: the bar runs inside the resident `wayface` process, so the indicator calls the center's toggle directly rather than through IPC.
- [x] Compositor source: Hyprland's event socket, replacing the periodic `hyprctl` child the notification runtime spawns today. Two sources for one fact is the defect being removed.
- [x] Clock policy: fixed 24-hour `HH:MM`, no seconds, no date, no configuration surface; redraw scheduled to the minute boundary.
- [x] Workspace policy: the bar's own output, ascending id, existing workspaces whether or not occupied, click to switch, no special workspaces.
- [x] Indicator policy: three states with do-not-disturb ahead of unread, no count.
- [x] Degradation: an absent or failed compositor socket empties the workspace module only; layer-shell absence disables the bar only.
- [x] Workspace-to-output mapping: events trigger, a `j/workspaces` and `j/monitors` request resolves. Verified against Noctalia's Hyprland backend, which refreshes rather than inferring.
- [x] Phases 1 to 3 delivered behaviourally: one bar per output with a reserved exclusive zone, a minute-boundary clock, workspaces from the event socket with click-to-switch, and a notification indicator that toggles the center. The periodic `hyprctl` child and its reap state machine are gone; the only remaining spawn is `xdg-open` for body links.
- [x] Corrected: the original `bar/state` reducer and an independently-owned `runtime/bar` surface lifecycle were never built, and after inspecting the shared `layer_listener`/`frame_listener` FFI wiring, both were dropped as targets rather than deferred. `ToastRuntime` is confirmed as the one legitimate owner of every surface kind's lifecycle; `runtime/bar` keeps owning only bar state. See Target Architecture for the reasoning.
- [x] Module row delivered: a generic right-side row, then a left cluster, both placed from `ModuleContent` values the layout cannot interpret. Hover keyed by module identity rather than row position.
- [x] Readings delivered: processor, memory, network throughput, power profile, network link, Bluetooth, sound, microphone, backlight, battery, date. Absent hardware contributes no module.
- [x] System-bus client delivered: read-only, created under the runtime's existing private GMainContext so `PropertiesChanged` arrives through the poll cycle already running. Verified live against `busctl`.
- [ ] Tray: a `StatusNotifierItem` host with a `com.canonical.dbusmenu` client. Not built.
- [ ] Verify the Hyprland event and request socket contract against the installed compositor version, including the v2 event payload shapes.
- [ ] Verify the local-time conversion against the system timezone database, including a daylight-saving transition.
- [ ] Run and record the manual multi-output Hyprland proof, including output hotplug, scale change, compositor restart, and exclusive-zone behaviour with maximized windows.

## Settled: how a workspace learns its output

The v2 workspace events carry an id and a name, but not the output the workspace belongs to. That mapping cannot be maintained from the event stream alone.

Noctalia resolves it by treating events as a **trigger** and a request as the **source of truth**: on activation, creation, destruction, and move it re-reads `j/workspaces` and `j/monitors` over the request socket rather than inferring the mapping. Wayface adopts the same rule, for the same reason — a mapping reconstructed from event history drifts the moment one event is missed, and a bar whose workspaces appear on the wrong monitor is worse than a bar that asks.

This is still event-driven. A request happens because something changed, never on a timer, and it travels over the already-open request socket rather than by spawning a process. The periodic child this plan removes is removed either way.
