# Notification Functionality Plan

## Decision And Scope

Wayface will provide Noctalia-equivalent `org.freedesktop.Notifications` functionality except inline reply, delivered in dependency-ordered phases. A phase is an incremental delivery boundary, not a reduction of eventual feature parity. `GetCapabilities` and server information MUST advertise only capabilities that are supported end to end by parsing, state, presentation, and signaling.

Notification images are supported. This reverses an earlier exclusion, and the reason it was reversed is what the exclusion had wrong: a sender that shows a person — a chat client, a mail client — attaches that person's avatar as an image rather than naming an icon, because there is no icon name for a human being. Drawing the application's own icon instead made every message from every contact look the same, which is exactly the thing an avatar exists to prevent.

Only `image-data` is read, under that name and the older `icon_data` senders still use. `image-path` is not: it is a path, and reading one would be this process opening a file a sender chose. A picture wider or taller than 1024 pixels is refused rather than scaled — past that it is not an avatar — and an accepted one is kept at 64 pixels, twice the slot it is drawn in, so a full history of them stays a few megabytes. Images persist as sidecars beside the history rather than inside it: the history is a text file a person can read, and a bitmap per record would turn it into a picture archive. A record whose sidecar is missing or unreadable shows its application's icon instead.

Inline reply is an excluded product decision, not a deferred phase. Wayface MUST NOT present a text field inside a notification, accept typed reply content, or advertise `inline-reply`. This exclusion is permanent and removes the KDE wire-contract verification it would have required. Notification interaction is limited to activating actions and dismissing records.

Bare `wayface` is a manually started, resident user-session process. It has no systemd user unit or autostart in the current scope. When the notification feature is enabled and Wayface owns the standard name, that resident process owns notification state and service lifecycle. `wayface notifications` is a short-lived secure private-IPC client that asks the resident process to open or focus the notification center. If the resident service is absent, it returns an actionable error; it never starts a second service.

If another daemon owns `org.freedesktop.Notifications`, notification service and its center control are feature-local unavailable. Wayface MUST not queue, steal, replace, proxy, or claim notification-server support, and `wayface notifications` MUST not open a misleading empty center. Unrelated Wayface features remain available.

The implementation remains Rust 2024 with no third-party Rust crates. D-Bus uses direct, narrow Rust FFI over GLib/GIO GDBus, with no C bridge and no D-Bus thread. A single same-thread `GMainContext` is owned by the runtime and integrated with the existing Wayland/timerfd `poll` cycle: dispatch pending Wayland work, prepare the GLib context, query and merge its pollfds with Wayland, timerfd, and private-IPC descriptors, poll once, then check and dispatch the prepared GLib context before reducing its owned actions. GDBus callbacks only decode bounded input and produce owned actions; they do not mutate state or surfaces directly. The session-bus name is requested without `DO_NOT_QUEUE`, so another notification server already holding it does not stop this shell: the request stays queued, the exported object stays registered, and ownership is taken over if that server unregisters. Contention degrades the notification feature and nothing else — the bar, the tray and the panels start and run either way. Only a failure to export the object itself makes the feature unavailable, with idempotent adapter teardown. Exact GIO ABI ownership, callback, polling, and variant-decoding details, plus upstream Freedesktop protocol conformance, are verification gates rather than open architecture choices: they are settled by checking, not by deciding. Toasts and the center require `zwlr_layer_shell_v1`; its absence disables presentation only and is reported clearly. A single runtime owner holds mutable authoritative state. The design uses typed actions and bounded effects, not global state, callback fan-out, or unbounded deferred work.

Current screenshot and wallpaper paths are notification clients using `notify-send`; they are not a notification daemon. Their migration is a separate implementation decision.

## Target Architecture

```text
D-Bus / timerfd / Wayland input / private IPC / persistence completion
                    -> NotificationAction
                    -> pure reduce(NotificationState, action, now)
                    -> bounded NotificationEffect(s)
                    -> runtime owns D-Bus, timers, I/O, surfaces, redraws
                    -> derived toast and center scenes
```

`NotificationState` is the sole authoritative notification state and is owned by the Wayface runtime event-loop thread. The reducer receives owned actions and explicit time, returns a transition/effect list, and never holds a proxy, file descriptor, GL object, timer, or D-Bus message. Rendering consumes derived UI primitives and cannot mutate policy or state.

| Module | Contract and ownership | Must not own |
|---|---|---|
| `notification/model` | Value types for IDs, request fields, urgency, residency, transience, close reasons, actions, sanitized markup, links, image descriptors, records, and validated limits. `category` and `desktop-entry` join it when storage claims to retain them. | D-Bus variants, Wayland proxies, clocks, storage, or GL textures. |
| `notification/policy` | Pure DND, timeout normalization, toast eligibility, placement, sound eligibility, and deterministic admission/eviction decisions. | Mutable state, callbacks, I/O, or per-surface behavior. |
| `notification/state` | State, actions, reducer, invariants, active/history projections, and derived presentation intents. | FFI, threads, filesystem access, timers, and direct rendering. |
| `platform/notification_dbus` | Same-thread GDBus connection/context, name acquisition, object registration, bounded parsing/serialization, callback-to-owned-action conversion, signal emission, and idempotent teardown. | Policy, persistence decisions, or direct UI mutation. |
| `runtime/notifications` | Explicit GMainContext prepare/query/check/dispatch integration with the Wayland/timerfd/private-IPC poll cycle; effects, bounded admission, persistence/decode lifecycle, and teardown. | Hidden policy in callbacks, a D-Bus thread, or worker writes to state. |
| `ui/notification_card` | The one pure card: layout, action buttons, dismiss control, markup/link hit testing, and interaction intents, shared by both hosts. | Expiry policy, queues, ID allocation, authoritative close decisions, or any text-editing surface. |
| `ui/notification_toast` | Pure stack placement of shared cards on the toast surface, and its input region. | Card composition, expiry policy, queues, or authoritative close decisions. |
| `ui/notification_center` | Pure newest-first placement of shared cards, DND, clear intents, scrolling, accessibility, and empty states. | Card composition, storage, D-Bus signals, or unbounded scrolling data. |
| `platform/notification_store` | Versioned bounded private-local history and validated icon/image sidecars. | UI state, direct reducer mutation, cloud sync, telemetry, or remote retrieval. |
| `platform/notification_sound` | Validated bounded local configured-sound playback adapter. | Notification policy, record ownership, or a bundled/theme sound fallback. |

**Where the table and the code disagree.** The contracts hold; the placement has drifted:

- `runtime/notifications` additionally owns the entire status bar — surfaces, Hyprland sockets, the clock timer, input, and rendering — which no row here grants it. `ToastRuntime` is 3370 lines and its name no longer describes it. Tracked as an open item in `Statusbar.md`.
- `notification/policy` is 17 lines holding only timeout normalization. DND, toast eligibility, admission, and eviction — everything else this row claims — live in `notification/state.rs` and `notification/toast.rs`.
- `notification/service.rs` is a three-line wrapper around `runtime::notifications::run` with one caller. It names no concept and isolates no effect.
- The UI rows live under `notification/` rather than `ui/`, and the D-Bus adapter is `notification/dbus.rs` rather than `platform/notification_dbus`. Naming only: ownership is as written.

Toast and center interactions become actions. A toast close button yields `DismissRequested { id }`; the reducer chooses one close transition and effect sequence. Hovering a visible toast pauses its expiry deadline; leaving it resumes the deadline from the time remaining when hover began, never resetting to the full timeout. A record with no deadline to begin with (critical urgency, or an explicit zero timeout) has nothing to pause, and the center holds no timers at all — only a currently visible toast is ever eligible.

## Protocol Contract And Invariants

The D-Bus adapter implements only capabilities Wayface supports. Any change to its direct GDBus FFI calls, ownership conventions, callback signatures, poll integration, or variant decoding MUST be re-checked against the installed GIO ABI declarations; any change to XML method signatures or signal semantics MUST be re-checked against the upstream Freedesktop notification specification. These are standing requirements on the code as it is, not a gate it passed once.

| Area | Required invariant |
|---|---|
| Session name | Acquire `org.freedesktop.Notifications` without queueing. If another daemon owns it, disable this feature locally, issue a concise diagnostic, and do not claim support. |
| `Notify` and replacement | Validate and bound every field. `replaces_id == 0` allocates a fresh nonzero ID. A valid replace target updates its record atomically, retains its ID, replaces its deadline, and promotes it to the top of the center ordering. An unknown or no-longer-replaceable ID creates a new record. |
| IDs | Allocate nonzero `u32` IDs with deterministic collision and wrap handling. Never reuse an ID while an action or close signal remains possible. |
| `CloseNotification` | Close an active matching ID with the standard closed-by-call reason. Unknown, already-closed, and evicted IDs are idempotent no-ops unless the specification requires an error. A stale request cannot close a replacement's newer record. |
| Expiry | `0` is persistent and positive values are milliseconds. Only sender default (`-1`) uses Wayface defaults: low 5 seconds, normal 10 seconds, critical persistent. Honor every explicit sender timeout. Expiry starts on receipt and is frozen while a record waits behind a full toast column, resuming with the time it had left when it is admitted. A record that died in the queue would be one nobody was ever shown and nobody could have answered. |
| Close reasons | Use standard numeric reason semantics and emit at most one `NotificationClosed(id, reason)` for each accepted lifecycle. |
| Actions | Validate key/label pairs, cap pair count and bytes, and invoke only an action still on the current record. A valid generic or `default` action emits `ActionInvoked` and then closes. `default` is never drawn as a button: pressing the card anywhere outside its other controls invokes it, on toast and center alike. Clicking a card with no default action does nothing; explicit close still dismisses. |
| Inline reply | Excluded. Never advertise `inline-reply`, never open a text field in a toast or the center, and never accept typed reply content. A reply hint from a sender is ignored like any other unknown hint. |
| Markup and links | Sanitize body markup against the specification's own whitelist and nothing wider: `b`, `i`, `u`, and `a`. Pango-only tags such as `s`, `tt`, `small`, `big`, `br`, and `span` are rejected, because they buy no real compatibility and only widen the sanitizer's attack surface. Decode the XML entities `&amp;`, `&lt;`, `&gt;`, `&quot;`, and `&apos;`; a bare or malformed `&` MUST survive as literal text rather than truncating the body. Sanitizing is unconditional: senders routinely emit markup without checking advertised capabilities, so raw markup must never reach the renderer. Support `<a href>` only for literal `http`, `https`, and `mailto` URIs. Wayface parses and hit-tests links, then invokes `xdg-open` with literal arguments only; no shell and no other schemes. |
| Body images | `<img>` is stripped and replaced by its `alt` text, or by nothing when `alt` is absent. Never render the image, never fetch it, and never display `src`, which is frequently a local path and would leak filesystem structure into a notification. |
| Capabilities | Return only fully supported end-to-end features, and return every one of them. Under-advertising is its own inaccuracy: a sender may downgrade content Wayface actually renders. `body` is advertised as soon as body text is displayed; `body-markup` and `body-hyperlinks` only once sanitizing and link handling exist. Never advertise inline reply, and never advertise `action-icons`, `body-images`, `icon-multi`, or `sound` without their complete paths. |
| Hints | Parse only allowlisted hints needed by enabled features. Bound types, nesting, strings, and decoded bytes, and ignore unknown hints safely. The allowlist is `urgency`, `resident`, `transient`, `suppress-sound`, `sound-name`, `desktop-entry`, `image-data` with its older spelling `icon_data`, and Wayface's own `x-wayface-file`. `image-path`, `sound-file`, `x`, `y`, `action-icons`, and unknown hints are ignored by decision, not by omission. |
| `x-wayface-file` | Names a file on this machine the notification is about. Wayface's own hint, because nothing standard means that: reading a value that means something else — an icon path, say — would put an Open button on every notification that happened to carry one. The path must be absolute and carry no scheme, checked when it arrives, again when it is read back off disk, and again when the button is pressed. It is handed to the opener as a literal argument, never a shell line. A path that no longer names a file is dropped from the record, which takes the button with it. |
| Sound naming | A sender may **name** a sound and never **point at** one. `sound-name` is looked up in the system sound theme; `sound-file` is ignored precisely because it is an arbitrary path supplied by any process in the session, and no sender-supplied path may ever reach a player. |
| Resident notifications | A record whose sender set `resident` is not closed by invoking one of its actions: Wayface emits `ActionInvoked` and leaves the record active until it expires or is closed. Media players depend on this, since a transport control that dismissed its own notification would remove the remaining controls. |
| Transient notifications | A record whose sender set `transient` is presented normally but never retained in center history or durable storage. The sender has explicitly said the record is not worth keeping. |
| Reentrancy and order | A D-Bus callback only decodes, admits an owned action, reduces, and arranges a reply. Signals are serialized after the committed transition in reducer-defined order; reentrant calls never observe half-applied state. |

Requests are untrusted input. The ingress baseline is deliberately conservative:

| Input | Limit |
|---|---|
| Each text field | 8 KiB |
| Action key/label pairs | 8 pairs |
| Decoded icon | 512 x 512 pixels, the 1 MiB of pixel data that bound implies |
| Accepted image | 1024 pixels on either edge, kept at 64 |
| Stored image sidecar | the bytes 64 x 64 implies; anything larger is not persisted |

Every ingress and effect has an explicit delivery class. Protocol replies, close signals, and lifecycle teardown are must-deliver and cannot be silently dropped. Redraw, layout, and persistence hints are coalescible. Optional diagnostics are droppable. The deferred-effect queue holds at most 64 entries, and that ingress cap is also what bounds a loop turn: a turn drains the admitted mailbox, and nothing larger can have entered it. Persistence writes at most one history snapshot per turn. Duplicate diagnostics are rate-limited to one per key per 5 seconds, over a table of at most 32 keys. A full queue coalesces replaceable work first, drops only droppable diagnostics, and otherwise returns a deterministic protocol reply/error for fully admitted input. Rejection releases or transfers every owned message, descriptor, and resource according to its owner; it cannot leak ownership. No callback path creates an unbounded queue.

## Product Policies

### The shared notification card

Toast and center render the **same card**, from one pure component, at one size. There is no second notification interface to design, style, or keep in sync. A card always carries its summary, body, hyperlinks, and dismiss control, and both hosts accept pointer input on it.

The card varies only by record state, never by host:

| State | Effect on the card |
|---|---|
| Unread | Urgency-colored border, consumed when the center is opened |
| Actionable | A sender's action buttons render only while the record is still active. Once it is closed, expired, or restored from storage, no action of the sender's can be invoked without emitting `ActionInvoked` after `NotificationClosed`, so none is drawn. A file the record named does not die with the sender — it is still on disk — so a closed record keeps the buttons that open it and loses the rest |
| Resident | Actions do not close the record, so its buttons remain until it expires or is closed |

The two hosts differ in exactly three ways, all behavioral rather than visual: a toast disappears on its own deadline, a toast surface shows at most five cards without scrolling, and the dismiss control resolves differently as described below.

A toast card is a live presentation; a center card is a retained record. Dismissing a presentation does not delete the record, but deleting the record ends its presentation:

| Control | Effect |
|---|---|
| Dismiss on a toast | Closes the notification with the user-dismissed reason and removes it from the visible and pending queues. The record stays in center history |
| Dismiss on a center card | Deletes the record from history, and additionally closes it with the user-dismissed reason when it is still active, because a deleted record must not remain on screen |

Because both surfaces accept input, the toast surface MUST restrict its input region to the union of the cards it draws. Its empty region is correct only while it draws no control, and its default infinite region is never correct: it would swallow pointer input across the whole column.

### Presentation, admission, and expiry

- Toasts render on exactly one surface bound to Hyprland's currently focused monitor, top center, below a safe top margin, and stack downward. The runtime resolves the focused monitor by matching its connector-style `hyprctl -j monitors` name to a live `wl_output.name`; malformed, ambiguous, unavailable, or unmatched results fall back to the lexicographically smallest live named output with a feature-local diagnostic. With no named live output, visual toasts are disabled while D-Bus and expiry continue. There are exactly five visible cards. On target-output change or removal, unmap and destroy the old surface, then create and configure one surface on the next available target. Records remain output-independent; the initial design has no per-output toast topology.
- Additional toast-eligible active records enter a FIFO pending queue in receipt order, capped at 50. When a visible card closes or expires, admit the next eligible pending record.
- At a full pending queue, a critical arrival evicts the oldest normal-priority pending entry; if none exists, the oldest low-priority entry; if every entry is critical, the oldest critical entry. A normal arrival evicts the oldest low-priority pending entry or is dropped when none exists. A low arrival is dropped. Normal and low arrivals never evict critical entries.
- The 100-record active cap is authoritative. When full, prefer critical records and deterministically evict the oldest normal active record. If all 100 active records are critical, a new critical is accepted by closing and evicting the oldest active critical with the standard undefined/internal close reason, emitting exactly one close signal, then applying normal history retention. Replacement resolves before cap admission: a valid replacement updates its current active record without consuming a new slot; an unknown or no-longer-replaceable replacement is a new arrival and follows this rule.
- A pending record expires on its receipt-based protocol deadline. It is removed from active/toast eligibility, never later shown as a toast, and may remain in history under the retention policy. Queue admission never resets, pauses, or extends expiry.

### DND, center, history, and storage

- DND persists across restarts. Enabling DND lets already-visible normal and low cards finish but suppresses new and pending normal/low toast admission; critical notifications remain eligible. Disabling DND never backfills suppressed records: only notifications received after DND is disabled become normal/low toast candidates. History behavior is unchanged, and all retained records remain in history.
- The center is dismissed by pressing anywhere outside it, through `hyprland_focus_grab_v1`. Presses inside it behave normally, so it stays non-modal in every sense except the dismiss gesture. Because its own press then counts as outside, the bar indicator only ever opens the center — that asymmetry is the point, since an icon that both opens and closes is ambiguous about which it will do. Without the protocol the indicator toggles instead: usable, and honestly degraded.
- The center sorts retained records newest received or updated first. A replacement updates and promotes its existing record to the top. Opening the center marks retained history read.
- The Clear control deletes only stored/history records. It never closes active notifications or dismisses toasts. Its bulk nature is why it differs from the per-card dismiss control, which does end a live presentation.
- Persist history across normal exits/restarts at `$XDG_STATE_HOME/wayface/notifications`. Storage requires an absolute user-owned XDG state root and a Wayface subdirectory with mode `0700`; there is no `/tmp` fallback. Open the trusted root once and resolve descendants descriptor-relatively with no-symlink containment, validate bounded regular files after opening, and use atomic writes with safe replacement handling. An unsafe or missing path disables persistence feature-locally while notification delivery continues. Stored data is private-local only and contains complete sanitized supported content: app identity, summary, body, urgency, category/desktop entry, action metadata, and supported icon/image sidecars.
- Retain at most exactly 500 notifications OR 64 MiB total storage, including image sidecars. On either bound, deterministically evict the oldest records and their associated sidecars. Restored records are center-only: never active, pending, or toast-visible, and never emit retroactive signals.
- There are no configurable per-app, category, or urgency filters or rules.

### Sound

- Play a system sound theme entry for every notification, including DND-suppressed records, except when the sender sets `suppress-sound`. Honoring that hint costs nothing and respects an explicit request from the sender.
- The sound is the theme entry named by the sender's `sound-name`, or a standard default when absent. Wayface bundles no sound of its own and stores no configured path, so there is no sound configuration surface to validate or protect.
- The resolved file must be a bounded local regular file under a system sound theme directory, resolved by Wayface rather than by the sender.
- Playback runs through the first available system player, chosen from a fixed candidate list the way terminals already are. Linking a sound library directly is rejected: a missing library would stop Wayface from starting at all, which contradicts sound being feature-local.
- A missing theme entry, an absent player, or a failed launch is silent feature-local degradation; notification delivery continues and playback never blocks the Wayland event loop.

## Lifecycle And Performance Requirements

- Startup creates runtime state and its same-thread `GMainContext`, connects the session bus, registers the D-Bus object, attempts name acquisition, restores bounded persisted history and DND, then accepts requests. Name loss or acquisition/connection failure disables only notifications and idempotently tears down its GDBus resources.
- Private IPC lives under a verified user-owned `$XDG_RUNTIME_DIR` Wayface directory with mode `0700`, never `/tmp`. It accepts only bounded validated center-control commands and reports absent/unavailable service actionably.
- Shutdown stops admission, unregisters D-Bus/private IPC, cancels timers and persistence/decode work, drains or drops bounded effects by policy, unmaps surfaces, releases renderer resources, and releases state. Cleanup is idempotent.
- The one event loop integrates D-Bus, private IPC, and `timerfd` with Wayland `prepare_read`/`read_events`/`dispatch_pending`. It never blocks on D-Bus, filesystem I/O, decoding, queue slots, worker joins, sound playback, or child processes.
- Bounded persistence, decoding, and sound work return owned generation-tagged results. They never mutate Wayland, D-Bus, renderer, or state directly; output removal, replacement, and shutdown make stale results harmless.
- Create exactly one toast layer-shell surface for the current focused-monitor target. It must acknowledge initial configure before its first buffer, keep at most one frame callback, and render only when dirty and frame-ready.
- Target-output change/removal unmaps and destroys the old toast surface, cancels only its output-local work, and creates/configures one surface on the next available target without losing authoritative records. Rebuild logical geometry and physical buffers for scale changes. Fractional scaling remains unavailable until both fractional-scale and viewporter exist.
- Layer-shell absence/removal hides toasts and the center but does not invalidate protocol state, history, or persistence. Surface, renderer, output, storage, sound, and D-Bus-name failures are feature-local; a fatal Wayland connection loss exits the manually started process cleanly.
- Use one next-deadline `timerfd` schedule for authoritative expiry. On wake, reduce all due expiries with explicit current time and rearm once. Coalesce redraw/layout/persistence work and bound noncritical work per loop turn.

## Noctalia Reference Baseline

The comparison baseline is the local Noctalia commit `e41c99439605df6d2fa62409139f96ded6ac7345`, not its moving main branch. This matrix is a planning reference, not a compatibility claim; Wayface retains its single-threaded, no-third-party-Rust-crate architecture and validates each advertised wire behavior independently.

| Noctalia feature | Wayface phase | Evidence or intentional difference |
|---|---|---|
| Freedesktop D-Bus notification service | 1 | Implement the standard contract only after GIO ABI and upstream XML verification. |
| Toast queue and urgency treatment | 2 | One primary-output surface, five visible cards, and bounded FIFO admission; intentionally no per-output toast topology. |
| Notification center and DND | 3 | Retained history is independent of toast admission; DND never backfills suppressed records. |
| Persistent notification history | 3 | Private local state only with descriptor-relative, no-symlink storage; intentionally no cloud or cross-device sync. |
| Actions, markup, and links | 4 | Actions/rich content are enabled only end to end. |
| KDE inline reply | none | Intentional difference: Wayface never presents a reply field or accepts typed reply content. |
| Application icons | 5 | Bounded local decoding off the event loop. |
| Notification images | 5 | `image-data` only, bounded on arrival and kept at 64 pixels; `image-path` stays ignored because it is a path. |
| Sounds | 5 | System sound theme only, named by the sender and resolved by Wayface; intentionally no bundled sound and no sender-supplied path. |
| Optional compatibility refinements | 6 | Advertise only evidence-backed, lifecycle-tested extensions; no broad compositor compatibility claim. |

## Feature-Parity Roadmap

Each phase is independently useful and cumulative. Later phases complete the stated full feature parity; no phase may advertise a later capability.

### 1. Protocol Core

**Scope:** resident service ownership, `Notify`, `CloseNotification`, `GetCapabilities`, `GetServerInformation`, typed state/reducer, IDs, replacement, receipt-based expiry, close reasons, bounded admission, signals, and `timerfd`.

**Non-goals:** presentation, center UI, persistence, DND, actions, markup, images, links, and sound capability advertisement.

**Acceptance criteria:** clients can notify, replace, close, and observe exact IDs and one ordered close signal; fake-clock timeout semantics are deterministic; capabilities are truthful; ownership conflict, name loss, and connection failure are feature-local unavailable with idempotent teardown; the same-thread GMainContext poll ordering is verified.

### 2. Toast Presentation

**Scope:** primary-output top-center stack, safe margin, downward layout, five visible cards, 50-entry FIFO pending queue, critical overflow policy, frame-paced layer-shell lifecycle, scaling, and explicit close.

**Non-goals:** center/history UI, persistence, DND, action controls, markup, links, images, and sound.

**Acceptance criteria:** queue admission/expiry semantics and all-critical fallback are deterministic; pending expiry never leads to later toast admission; primary-output churn leaves no stale proxy or buffer and leaves exactly one replacement toast surface when an output is available.

### 3. Center And Durable History

**Scope:** center UI, newest-first/read state, DND control, clear-history semantics, private-local persistence at the defined state path, complete sanitized supported content, 500-or-64-MiB deterministic retention, and center-only restoration.

**Non-goals:** per-app/category/urgency filters, remote sync, telemetry, raw D-Bus payload persistence, or restoring active toasts.

**Acceptance criteria:** restart restores bounded center-only history and DND; clear never affects active records; replacement promotes its record; corrupt, oversized, unsafe, or missing storage fails locally without stopping service.

### 4. Actions And Rich Content

**Scope:** generic/default actions, the `resident` and `transient` hints, the specification's `b`/`i`/`u`/`a` markup whitelist with XML entity decoding, `<img>` reduced to its `alt` text, safe link parsing/hit testing/opening, and actions in toast/center.

Wayface never performs an action itself. An action key is an opaque string whose meaning belongs to the sending application; Wayface only reports which key was pressed. Body hyperlinks are the single exception, and the only place Wayface executes anything on a sender's behalf, which is why their scheme and argument handling are restricted so tightly.

**Non-goals:** inline reply or any other text-entry surface, arbitrary markup, arbitrary URI schemes, arbitrary command execution, shell invocation, or unsupported compatibility extensions.

**Acceptance criteria:** only current-record actions invoke; action signals precede exactly one close, except on a `resident` record, which stays active with no close at all; actionless toast clicks are inert; sanitizer and URI policy reject unsupported input; a bare `&` survives sanitizing; a `transient` record never reaches history or storage; markup is sanitized whether or not `body-markup` is advertised. No interaction path opens a text field, and `inline-reply` is never advertised.

### 5. Icons And Sound

**Scope:** bounded application-icon resolution and decoding off the event loop, a sender's own `image-data` bounded and kept small, renderer-local textures, a system-theme sound for every notification, and feature-local silent degradation.

**Non-goals:** images named by path rather than sent as data, network retrieval, cloud storage, a bundled sound, a sender-supplied sound path, a sound configuration surface, or decoding and playback on the event loop.

**Acceptance criteria:** a malformed icon name, an unresolvable icon, a missing theme entry, and an absent player are all harmless; the advertised icon capability matches rendered support; an oversized or malformed `image-data` is refused without costing the notification, and `image-path` is ignored without diagnostics; sound failure does not affect notification delivery.

### 6. Refinements And Compatibility

**Scope:** urgency styling, multi-line body presentation, operational diagnostics, compositor capability matrix, and evidence-backed optional compatibility methods.

The body wraps onto a three-line budget and is cut with an ellipsis beyond it. A card grows with its own body up to that budget rather than reserving a fixed height, so a one-line notification does not draw the empty space a three-line one needs.

This reverses the original fixed-height decision, which argued that variable heights would break whole-card scrolling and the derived toast-surface size. Both were reworked instead: the center accumulates each card's measured height when it decides capacity and maximum scroll, and the toast surface derives its size from the tallest card a record can produce. Neither now assumes a shared card height.

Accessibility is excluded from this scope. A screen-reader surface means an AT-SPI implementation, which is a subsystem rather than a refinement, and the plan forbids advertising an extension without evidence-backed lifecycle tests. Recording it as excluded is honest; leaving it listed and unbuilt would not be.

**Non-goals:** a plugin system, scene graph, remote notification bridge, configurable notification filters, or broad compositor claims without validation.

**Acceptance criteria:** every advertised extension has focused protocol/lifecycle tests and explicit feature-local degradation; a body of any length stays readable within its line budget; a condition that recurs every loop turn reports at most once per interval and cannot grow the diagnostic table without bound.

## Test Strategy

| Layer | Required coverage |
|---|---|
| Model and policy | ID allocation/wrap, replacement promotion before cap admission, explicit/default timeout behavior, oldest-normal and all-critical 100-active admission with exactly one close signal, FIFO queue/critical overflow, receipt-based pending expiry, DND transition/no-backfill rules, 500-or-64-MiB eviction, markup/URI sanitization, and configured-sound validation. |
| Reducer/effects | Ordered notify/replace/close/action/expiry sequences; signal ordering; must-deliver versus coalescible versus droppable classification; full-queue deterministic errors and resource release; the 64-effect cap that also bounds a loop turn; 5-second keyed diagnostic limit; inert actionless clicks; clear-history isolation; reentrant ingress; stale requests/results; one-next-deadline selection; and hover pause/resume — remaining time preserved rather than reset, no-op on a persistent or already-paused record, and never stranded past a surface, pointer, or list-membership change. |
| D-Bus and private IPC | Valid/malformed variants, odd action arrays, 8 KiB text-field limits, 8 action-pair limit, 512 x 512 / 1 MiB decoded-image limit, bounded replies, name conflict/loss/connection failure, truthful capabilities, same-thread GMainContext prepare/query/check/dispatch order, actionable absent/unavailable center control, and ordered signals. |
| Runtime/timers | Deterministic `timerfd` arm/rearm/cancel, merged GMainContext/Wayland/timerfd/private-IPC polling, bounded work per turn, no D-Bus thread or state mutation by workers, persistence/decode/sound generation rejection, and no event-loop blocking. |
| Wayland presentation | Primary-output selection/change/removal, exactly-one-surface replacement, initial/coalesced configure, layer-shell absence/removal, scaling, one-frame-callback rule, link/action input intents when enabled, and teardown. |
| Persistence | Absolute user-owned XDG root, `0700` subdirectory, descriptor-relative no-symlink containment, bounded regular-file validation, atomic-write and safe-replacement failure, complete sanitized restoration, exact record/byte eviction including sidecars, feature-local degradation, DND restoration, and clear semantics. |
| Nested-compositor smoke | Repeatable startup and D-Bus smoke with a unique runtime environment, bounded cleanup, mapping, output removal, and scale-change coverage. |
| Manual active-Hyprland proof | Verify D-Bus delivery and primary-output top-center stacking, five-visible/FIFO behavior, DND critical bypass, scale changes, output removal, missing layer-shell behavior, and D-Bus name conflict. Automated tests do not substitute for this manual Hyprland proof. |

Property-style action sequences should assert no duplicate active IDs or close signals, no resource count above a cap, no deadline for persistent/closed records, no later toast for an expired pending record, and no reference to removed output state. Preserve minimized failing sequences as regressions.

## Pre-Implementation Decisions

- [x] D-Bus architecture: use direct narrow Rust FFI over GLib/GIO GDBus, with no third-party Rust crate and no C bridge.
- [x] Service/CLI topology and ownership policy: bare `wayface` is manually started and resident; no systemd unit/autostart is in current scope. `wayface notifications` is a short-lived secure private-IPC client. A competing daemon makes notifications feature-local unavailable and the center command actionable rather than misleading.
- [x] Toast policy: exactly one primary-output top-center safe-margin surface, downward five-card stack, 50-entry FIFO queue, decided critical overflow, receipt-based expiry while pending, and deterministic primary-output replacement.
- [x] Timeout and active-admission policy: sender default uses low 5 seconds, normal 10 seconds, and persistent critical; explicit sender values are honored. Active records cap at 100 with deterministic critical preference, oldest-normal eviction, and all-critical close/evict fallback with exactly one close signal.
- [x] DND/center policy: DND persists; enabling it preserves visible normal/low cards but suppresses new/pending normal/low admission, critical bypasses, disabling never backfills, and history is unchanged. Center is newest-first, replacements promote, opening marks read, and clear affects history only.
- [x] Persistence/privacy policy: private-local `$XDG_STATE_HOME/wayface/notifications` requires an absolute user-owned root, `0700` Wayface directory, descriptor-relative/no-symlink containment, bounded regular-file validation, atomic writes, safe replacement, feature-local unsafe-path degradation, center-only restoration, and exactly 500 notifications OR 64 MiB including sidecars with deterministic oldest eviction.
- [x] Filtering policy: no configurable per-app, category, or urgency filters/rules.
- [x] Action and rich-content policy: valid actions invoke then close unless the sender set `resident`; markup is sanitized with the specification's `b`/`i`/`u`/`a` whitelist plus entity decoding, unconditionally; `<img>` degrades to `alt` text; links are restricted to literal `http`, `https`, and `mailto` `xdg-open` arguments. Wayface reports action keys and never interprets them.
- [x] Hint policy: honor `urgency`, `resident`, `transient`, `suppress-sound`, `sound-name`, `desktop-entry`, `image-data` (and `icon_data`), and `x-wayface-file`; ignore `image-path`, `sound-file`, `x`, `y`, `action-icons`, and every unknown hint by decision.
- [x] Inline reply is permanently excluded: no reply field, no typed reply content, no `inline-reply` capability, and no KDE wire-contract verification.
- [x] Sound policy: every notification plays a system sound theme entry unless the sender sets `suppress-sound`; the sender may name a sound but never supply a path; playback spawns a system player rather than linking a sound library; every failure is silent feature-local degradation.
- [x] Notification images are supported through `image-data` only, bounded at 1024 pixels on arrival and kept at 64, persisted as sidecars beside the history. `image-path` stays excluded because it is a path this process would have to open. Application icons remain a separate feature.
- [x] Conservative ingress and backpressure limits: each text field is at most 8 KiB; at most 8 action key/label pairs; decoded icons are at most 512 x 512 pixels, which is the 1 MiB of pixel data that bound states; an accepted image is at most 1024 pixels on either edge and is kept at 64; deferred effects cap at 64, which is also what bounds one loop turn; persistence writes at most one snapshot per turn; duplicate diagnostics rate-limit to one per key per 5 seconds over at most 32 keys; must-deliver, coalescible, and droppable work have explicit full-queue handling.
- [x] Validation approach: require both a repeatable nested-compositor smoke and manual active-Hyprland proof; automated coverage does not replace the manual proof.
- [x] Pre-implementation review blockers: resolved as documented decisions for same-thread GDBus integration, bounded delivery, all-critical admission, primary-output topology, DND transitions, storage containment, KDE compatibility claims, and the pinned Noctalia baseline.
- [x] Phase 5 delivered: application icons resolved from `app_icon` and `desktop-entry`, decoded off the event loop, drawn in the shared card with a glyph fallback; system sound-theme playback named by `sound-name` and silenced by `suppress-sound`.
- [x] The exported XML was checked against the upstream Freedesktop specification, member by member, and is pinned by a test. It found `ActionInvoked` emitted but never declared, so anything that introspected this interface was told the actions the cards draw lead nowhere.
- [x] Every C function this shell declares was checked against the installed headers: all 96 in the GLib/GIO/Pango/Cairo/rsvg family exist, and every arity and variadic form matches its prototype.
- [ ] Still unverified, and the harder half: parameter *types* rather than counts, struct layouts, ownership conventions, callback signatures, and variant decoding. Arity agreeing does not mean `gint` and `guint32` agree.
- [x] Phase 6 delivered: urgency-driven accents, a three-line body budget on cards that grow with their own body, and bounded operational diagnostics at one message per key per five seconds. Accessibility is excluded as a subsystem rather than a refinement.
- [x] The limits are verified by tests rather than by reading: every one of the four text fields refuses a notification past 8 KiB and accepts one exactly at it; an over-long action string costs only its own button; the action pair count caps at eight; the mailbox is the ingress cap and the per-turn cap at once, named as one rule so two cannot drift apart; a turn writes at most one history snapshot however much arrived; and a repeating diagnostic speaks once per key per five seconds over a table that drops its oldest key rather than growing.
- [x] Cleanup on rejection was audited rather than tested, because a reference count is not observable from a test here. It is correct by construction: every bounded string is decoded before any other child reference is retained, so a refused field cannot leave a GVariant behind; the four retained children are released on the one path that reaches them; and the only fallible step after that release comes after it. A refused call still answers its invocation with a D-Bus error rather than leaving the sender waiting.
- [x] Proven against a live Hyprland, with the reference shell running beside it the whole time. D-Bus name conflict: the other shell holds the name, this one queues for it, says so once, and every other feature runs — the notification service is the only thing degraded. Output replacement: a headless output was created under a running shell, which drew its bar on it, then removed while running, then added and removed three times over; no error, and the process outlived all of it. Scaling: that output was created at scale two and the bar drew correctly on it.
- [x] `./smoke.sh` is that repeatable proof. It runs five scenarios against a live session — a name already taken, a name owned, do-not-disturb read back across a restart, a state directory the shell may not use, and an output created and removed under a running shell — and leaves nothing behind. It deliberately does not look at the screen: comparing pixels across a live desktop is a check that fails on a wallpaper change, and a smoke nobody trusts is worse than one that checks less.
- [ ] Still owed: the absence of `zwlr_layer_shell_v1`, which needs a compositor without it and so cannot be driven from a session that has one; and the visual proof, which is why the plan asks for eyes as well as a script.

## Initial Slice Boundary

Implement the truthful bounded protocol core first, then toast presentation. Complete center/history and durable storage before claiming those capabilities; add actions/rich content and then images/icons/sound only when their complete end-to-end paths exist. This sequencing preserves full planned Noctalia-equivalent functionality without prematurely advertising it.
