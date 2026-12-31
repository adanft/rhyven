# Native authentication agent

`rhyven polkit` is an optional, separately invoked, long-lived unprivileged agent.
It registers through native libpolkit for this process's Unix session. It is not part
of the resident service, does not claim an overlay control slot, and does not replace
another agent. Nothing starts it automatically; no installer, service unit, policy,
or lock-screen PAM stack is changed.

It has been tried by hand in one live session, on 2026-12-31 with polkit 128 and Hyprland
0.57.2: `pkexec true` with the right password was authorized, and a wrong one cleared the
field and showed the error. Nothing else here has been verified against a live authority or
GUI session, cancelling included.

The polkit DSOs are eagerly linked. They must be installed for **every** command in
this binary to load, even if the optional agent command is never invoked. Optional
agent startup is not optional dynamic-loader dependency resolution.

## Interaction and display support

- Polkit-local text is 16 logical pixels, measured and painted with the same font,
  weight and integer scale. Shared modal typography is unchanged. The order is:
  padlock/Authentication, an optional multi-account chooser, supplied
  message and always-visible primary-accent action ID, information/current prompt,
  the 42-pixel response capsule, the latest error, and trailing Cancel/Authenticate pills.
  There is no disclosure button. The message is preserved, not rewritten into an app name.
- Requesting-application identity is not inferred. Optional authority policy description
  and vendor are explicitly labeled `Policy` and `Policy vendor`; absent fields are omitted.
  A single offered account still has no account row. Multiple accounts retain a compact
  primary-accent selector; Up/Down or clicking cycles only offered UIDs. An asynchronously
  resolved account label follows its UID, so ellipsis cannot hide the numeric identity.
  Lookup failure leaves the numeric selector unchanged. No NSS lookup is performed.
- Tab/Shift+Tab skip absent, disabled and non-scrolling controls. Message/details,
  information/prompt and errors scroll independently: focus an overflowing region and
  use Up/Down, or wheel over it. A right-edge scroll indicator marks each overflow;
  Up/Down outside a region or account chooser scrolls the message/details region.
- Only trimmed, case-insensitive `Password` and `Password:` hidden prompts are omitted.
  Echo-enabled, localized, OTP/PIN and other prompts remain intact beside the field.
  Information and processing text are centered above input in the informational tone;
  errors wrap below it in the danger tone. The backend retains only its latest notice.
  There is no trusted expiry field, so no lockout claim or invented countdown is shown.
- Enter submits once after queue admission. Backspace removes whole characters.
  Physical-key repeat uses one-shot deadlines, not cached credential text. Clipboard,
  paste, cut, selection export, and general TextEditor state are not used.
- Hover is independent of keyboard focus and uses the last presented card geometry.
  Cancel, Authenticate, the multi-identity selector and the editable response field provide
  feedback. Authenticate submits a current response or manually retries a session that
  failed before any response was delivered; it remains visible but inert while preparing,
  waiting or checking.
  Empty current responses remain submittable. Both buttons use the same `ControlColors`
  hover pair as Wi-Fi/Bluetooth: `secondary/on_accent`. Keyboard focus marks the button
  edge without changing its fill or adding an underline. Pointer entry changes the fill
  and text together even on a focused button. Disabled Authenticate stays muted.
  Normal Cancel uses `surface_raised/text`; enabled Authenticate uses `primary/on_accent`.
  During Checking only, Cancel ignores hover/focus highlighting: its fill stays
  `surface_raised` and its label uses `primary`. It remains actionable throughout.
  Cursor-shape uses the existing default, pointing-hand and text (I-beam) shapes; only
  the current pointer-enter serial is retained, cleared on leave, cancellation, pointer
  loss and teardown. A new prompt clears the old hover and hit layout until presentation.
- The focused editable field has a 500 ms blinking caret, driven by the launcher's
  `InputTiming` policy and the existing one-shot `SessionPump`. Typing, Backspace and
  refocus reset the visible phase. Blur, submission, identity change and cancellation
  remove the caret deadline. No input text enters the timing helper's repeat cache.
  Pango shapes the actual displayed mask (still capped at 64 marks) or borrowed echo
  text under the field's ellipsis constraint. The tail caret is clamped inside the
  shared field viewport; long input remains ellipsized, not horizontally scrollable.
  The renderer asks the existing Pango cursor-position owner for only the tail stop;
  it does not build the launcher's full visual-navigation map for each blink.
  Nonempty hidden masks are vertically centered by their actual constrained glyph ink,
  including any ellipsis; horizontal start alignment is retained. Empty and echo-enabled
  fields keep normal line metrics, and the caret keeps its clipped line-metric height.
- Escape/Cancel clear input and remove the surface on the next event-loop turn while
   native cancellation finishes. Success and cancellation close normally. A failed session
   clears protected input, stops repeat/caret timing and shows `Authentication failed`
   together with the latest backend notice in its original information/error band.
   Only actual errors become sticky failure text; information is never promoted to danger.
   The card and outer request remain present.
   After failure of a session that actually received a user response, one fresh session is
   prepared automatically for the same identity/cookie and next generation. No response is
   replayed or submitted automatically. Only the matching actual native prompt creates a
   fresh empty protected field, restores input focus and starts the caret. Failure text stays
   visible until the next admitted user submission, identity change or cancellation.
   A fresh session failing before any response cannot trigger another automatic preparation:
   its actual backend message remains visible and Authenticate offers a controlled manual
   retry. Cancel stays available. No prompt is fabricated and there is no success toast.

### A failed attempt is not a completed outer request

The public `PolkitAgentSession::completed(FALSE)` signal does not distinguish rejected
credentials from helper spawn/read/EOF/protocol failures. The upstream implementation
maps all of these to the same boolean (`io_watch_have_data`, `complete_session` and
`polkit_agent_session_initiate` in
[polkitagentsession.c](https://github.com/polkit-org/polkit/blob/master/src/polkitagent/polkitagentsession.c)).
Consequently the agent does not claim "wrong password" or classify the cause from localized
text. Preparation eligibility is instead a session-local fact: a protected response was
delivered through the native response call. It is recorded after the call returns, including
synchronous failure signals, and starts false in every new session. The UI's queue-admission
state alone cannot grant this eligibility.
The listener's outer callback is independent: upstream
[polkitagentlistener.c](https://github.com/polkit-org/polkit/blob/master/src/polkitagent/polkitagentlistener.c)
keeps the cookie/cancellable pending until `auth_cb` finishes the listener request.
Rhyven therefore retires a failed session outside its callback, publishes a generation-bound
`AttemptFailed`, and retains the original task, cookie, cancellable and offered identities.
The outer task completes once on success, cancellation, authority loss or fatal closure,
never just because a session returned false. Cancellation is checked before attempt failure
and before starting a session, including cancellation signals emitted by session cleanup.

PAM/polkit enforce account policies. Their actual notices are displayed without invented
attempt counts, lockout expiry, countdowns or automatic loops. Rhyven's request-wide event
budget is not reset on retry; exhaustion reports an authentication-service event limit,
not an account lock. A genuine terminal service/resource failure acknowledges native
completion immediately while retaining an accurately disabled card, with no retry capability
after task completion. The card remains until dismissal or replacement by the next valid
request; it does not hold the native admission slot. Authority loss ends that native
session and never replays its requests; the runtime may register a fresh listener only
after complete cleanup, under the bounded recovery policy below. Wayland connection loss
remains fatal.

### Surface and input lifecycle
- One full-output backdrop absorbs outside clicks without dismissal or click-through.
  Only that output is covered. Each new request creates a layer role with a null output,
  exactly as the launcher does. Hyprland selects the focused monitor at role creation;
  layer rules may override compositor placement. This is not a portable focused-monitor
  guarantee: other compositors choose their own output under layer-shell's null-output
  policy. There is no IPC request, worker, startup snapshot or registry-order guess.
  The first `wl_surface.enter` identifies the output among at most 16 bound outputs.
  An initial empty-input frame allows mapping; keyboard/click input waits for a frame
  at that output's validated integer scale. No enter/corrected frame within the existing
  five-second presentation deadline cancels the request rather than waiting indefinitely. Later focus
  changes do not retarget the request; entering a different output fails closed.
- Required: `wl_compositor` version 3, layer-shell, a keyboard seat and an output.
  Globals bind at the supported/advertised minimum. Integer scaling supports 1–8;
  buffers are bounded to 16384 per dimension and 64 Mi pixels. Fractional scaling requires
  both `wp_fractional_scale_manager_v1` and `wp_viewporter`; preferred numerators are
  bounded to 120–960 (1–8 in units of 1/120). Until a preference arrives, integer scaling
  remains active. Buffers use the shared ceiling conversion, buffer scale 1 and a viewport
  destination matching the logical configure size. Input, hit targets and layout remain
  logical; scale changes invalidate presented hit geometry and gate input until a corrected
  frame. Missing either global retains integer scaling without disabling authentication.
  A pair advertised later is used when the next presentation surface is created.
  Height is the sum of measured visible blocks, shared padding
  and gaps only between present blocks; absent information, prompt and error text add
  no empty bands. Width is capped at 480 logical pixels. Long content uses the available
  whole text rows, retaining at least one line per nonempty scroll region. There is no
  fixed 360-pixel minimum height: actual text metrics, button widths and essential visible
  geometry determine whether the output fits. Insufficient room is refused, not hidden.
  Notice changes are laid out afresh; hit targets follow the last presented geometry.
  Cursor-shape support is optional; without it pointer appearance is compositor-dependent,
  while keyboard operation remains available.
- Initial absence of keyboard focus is tolerated for five seconds from opening the
  surface. If a first frame was drawn but focus never arrived, that request is cancelled,
  input/repeat are cleared, and the surface is removed; the healthy agent stays alive.
  A real enter followed by leave still clears/cancels. Pointer loss retires the cursor
  device before the pointer, clears its position, and cancels only an active request;
  idle keyboard operation survives. Regain creates a fresh pointer and lazily creates
  a new cursor device on enter. Live capability loss sends cursor destruction followed by
  `wl_pointer.release` for version 3 or later, consuming the proxy exactly once. Older
  pointers have no release request and retire locally until disconnect. Connection/global
  loss still uses local-only teardown. Deterministic tests cover version selection and
  cursor/pointer ordering; live compositor resource churn has not been validated.
  Removing either optional scaling global retires its extension proxies locally. Because
  local viewport destruction does not remove its server-side destination state, the runtime
  replaces the presentation surface rather than reusing stale viewport geometry. Typed input
  is cleared, focus/configure readiness is reacquired, and integer fallback remains restricted
  to the original output. This sends no authentication selection, response or retry. A request
  already cancelling keeps its original cancellation deadline and is not reopened. Extension
  server objects retired locally remain the connection's responsibility until disconnect.
  Keyboard capability loss, active-output removal and compositor closure of the dialog
  cancel only the affected request and immediately remove its presentation. Hidden input,
  pointer serials, repeat and caret state are cleared. A live keyboard capability loss
  sends `wl_keyboard.release` on version 3 or later, consuming the proxy once; older
  versions retire locally. Regain creates fresh keyboard/XKB state, never restores input.
  Requests arriving without a keyboard or output are cancelled before native identity
  selection. The existing cancellation/terminal acknowledgement fence still applies.
  Required-global removal, renderer failure or Wayland connection loss remain fatal;
  these failures require a fresh invocation, not in-process Wayland reconnection.

This is **not a secure desktop or a session lock**. It uses ordinary compositor-managed
layer-shell focus, without Hyprland's dismiss-on-grab mechanism.

Caps Lock is shown only for a focused prompt, using `Keyboard::caps_lock_active` rather
than examining response text. Modifier changes and keymap replacement refresh the measured
public information band; focus loss hides it and retains the existing cancellation/wipe
behavior. The indication uses the same 16px logical text style and informational tone as
other public notices. It is not a new error, a password-reveal control or a screen-reader
transport.

## Runtime integration contract

1. At this CLI command's startup boundary, re-exec the `rhyven polkit` command with
   `polkit::sanitize_command` when diagnostic variables are present. This changes only
   the child environment. Do not call process-global `set_var` or `remove_var` after
   threads exist. `Agent::start` refuses either variable if this boundary was missed.
2. Start `Agent` after Wayland discovery and an EGL capability probe in that process;
   no idle surface is mapped. Native registration binds a Unix session
   derived from this process's PID. There is no Unix-user subject fallback.
3. Poll `Agent::fd`, drain its wake, then consume ordinary events and the separately
   reserved terminal result. `Status` is atomic and cannot be lost to a full queue.
4. For each `Event::Request`, construct `Conversation` with the current uid and send
   `Command::Select` using its session and selected identity. Use only offered uids.
   Optional account labels come only from matching offered UIDs through asynchronous
   AccountsService reads. Policy description/vendor come from native authority enumeration,
   never caller details or message inference. Avatars, icons, URLs and application identity
   are not loaded. Identity changes increment the session generation without changing the
   offered-UID set or the request-scoped metadata identity.
5. For a prompt create `Response::new(echo)`. Edit characters directly, never through
   a `String`/TextEditor. Hidden responses expose no echo text. A successful queue send
   transfers the response owner; only then call `Conversation::submitted`. A refused
   send returns ownership. Replace/wipe input on identity change, cancel, or terminal.
6. On `AttemptFailed`, clear protected input without terminal acknowledgement. When the
   native event confirms prior response delivery, enter `Preparing` and admit one existing
   `Command::Select` for the next generation without a button press. Full queues preserve
   that pending preparation; native command consumption wakes the UI to retry admission,
   never a timer or spin loop. The native loop drains already queued commands with a
   nonblocking GLib dispatch between them so coalesced eventfd wakes cannot strand a command.
   Otherwise retain controlled manual retry. Failure text survives generation/prompt changes.
   No prompt/response is fabricated, and no old response is attached to a fresh session.
7. On terminal, reconcile any queued matching request before discarding stale prompts/input and
   finish the model and acknowledge exactly once, after draining old events. The native
   GTask has already completed. For an ended failure, retain the public error card but accept
   no response or identity change. Acknowledgement can immediately enqueue the next request,
   so never drain events after it. A new request replaces the ended presentation with a fresh
   surface, focus, output selection, timing and protected-input state. Dismissing the old card
   neither acknowledges again nor cancels a queued new request. Helper authentication success
   is **not** evidence that the privileged operation succeeded. A request cancelled before
   its first UI turn is acknowledged without changing an earlier retained error card or
   opening a surface. An unseen terminal error gets its own request context and error card,
   without sending identity selection or a response. Duplicate/stale terminals are rejected
   independently of whether an old card remains visible.
8. Use a bounded `shutdown(Duration)` outside live rendering. `false` means cleanup is
   still in progress. Drop never joins. The worker owns all callback data and native
   objects even after the caller leaves. A shutdown timeout is fatal and forbids replacement.
   Authority-loss recovery may create a new worker only after the old owner has finished
   native cleanup and the entire old UI state, channels and Wayland connection are dropped.

The runtime implements five-second Wayland barrier and registration deadlines. Each
request has separate presentation and initial-focus obligations, both due five seconds
after opening. Missing configure/first render cancels the request even if focus arrived.
Initial focus timeout after presentation also cancels only the request. Cancellation has its own
five-second terminal wait, never extended by duplicate cancellation or late enter.
Late prompts cannot restore input while cancelling or after completion. Terminal cleanup
discards queued prompts before acknowledgement; failed cards retain presentation only.
Only non-secret request metadata remains in the dialog during the cancellation wait. Once both first frame and
initial focus have arrived, there is no password-entry timeout. Existing one-shot pump
arming selects the next startup/focus/cancellation, physical-key repeat or caret deadline.
Only a focused editable response arms caret blinking; idle and submitted dialogs do not.
Dirty frames remain pending while a frame callback is outstanding; no periodic poll was introduced.

A one-shot watchdog also bounds synchronous startup calls to
15 seconds and UI teardown to two seconds. Those watchdogs hold no runtime/native
pointers and exit with code **70** through `_exit` on expiration; native cleanup is
not claimed. Ordinary backend shutdown waits at most 500 ms. Neither watchdog remains
as a periodic idle timer.

## Bounds and trust boundary

| Rhyven-owned resource | Admission / overflow behavior |
| --- | --- |
| Active requests | One, including the brief terminal acknowledgement interval; an ended error card does not retain admission |
| Offered identities | 1–16 unique Unix uids; unsupported identities reject the request |
| Action / icon / detail key | 512 bytes each; oversized input rejects, never truncates |
| Message / prompt / notice / detail value | 4096 bytes each; invalid UTF-8 rejects |
| Details | At most 32 entries, validated but not retained or interpreted |
| Cookie | At most 1024 bytes, private protected allocation, never presentation/log data |
| Native conversation events | 64 per request, including identity restarts |
| UI events | 16 slots; full queue ends the request rather than dropping conversation meaning |
| Commands | One slot; nonblocking refusal returns ownership |
| Terminal / cancellation / shutdown | Separate reserved slot / atomic state; never queued behind responses |
| Response | 1024 UTF-8 bytes; embedded NUL/newline/CR refused at input |
| Optional enrichment | One async operation in flight across all request generations; one separate result slot |
| Account labels | At most 16 offered UIDs, 256 bytes each; no lookup for a single offered identity |
| Policy description / vendor | 512 / 256 bytes; exact action match among at most 256 enumerated entries inspected |
| Account property reply | Exact `(a{sv})`, at most 64 properties, matching unsigned 64-bit `Uid`; bounded name copies |
| Enrichment deadline | One two-second GLib source per whole batch, plus finite GDBus call timeout; timeout publishes only completed optional fields |

These are **Rhyven callback admission, retained-state, and queue bounds**. Native
libpolkit/GLib allocate full D-Bus metadata/identity lists and helper lines before
calling Rhyven. Those preceding allocations and library/kernel credential copies are
outside this guarantee. Native transport is trusted, not replaced or intercepted.
In addition, the public `polkit_details_get_keys` API allocates a complete native
temporary key vector during admission, before its 32-entry limit can be checked;
Rhyven frees that vector on every path. There is no public bounded iterator in this
API. This native allocation/free work is also outside Rhyven's allocation bound and
stays on the worker, never the rendering thread.

Optional metadata follows the same native allocation limitation. Polkit enumeration finishes
by constructing the complete native action-description list before Rhyven scans at most 256
entries. The entire list and every native reference are freed, including entries beyond the
scan limit. GIO materializes complete AccountsService replies before the property/name bounds
are applied. Native allocation, decoding and full-result destruction are not covered by a
hard time or allocation bound. The two-second deadline is event-loop cancellation, not
preemption of native code; it cannot guarantee that a stuck native callback has returned.

## Optional enrichment lifecycle

`platform/polkit/native/enrichment.rs` runs on the existing private owner context. It uses
native asynchronous policy enumeration, asynchronous system-bus acquisition, then serial
read-only AccountsService `Properties.GetAll` calls for multi-identity requests. Account
calls use `NO_AUTO_START`: an absent optional service is not activated. They address only
`/org/freedesktop/Accounts/User<offered UID>` and require the returned `Uid` to match before
accepting `RealName`, or `UserName` when the real name is absent or unusable. Display strings
reject invalid UTF-8, controls, bidi overrides/isolates and over-budget values rather than
substituting or truncating their meaning. No user-environment name is trusted as a fallback.

There is one lookup pending at a time, not one worker or callback per offered account.
Cancellation, authority loss and request replacement cancel the batch. A replacement waits
until the prior callback has finished; it cannot accumulate another pending native operation.
Every callback owns its storage, calls the matching native finish API even after cancellation,
and validates request and operation identity before accepting a result. Shutdown cancels and
drains outstanding completion callbacks under the existing process shutdown containment.
No new worker thread, periodic polling, authentication protocol or policy change is added.

The UI receives at most one optional snapshot per request through a separate one-slot channel.
Overflow drops only enrichment; it cannot consume a conversation-event or response slot.
The UI revalidates request ID, action ID, offered UIDs and display bounds. Cancelled, ended
or replaced requests reject late snapshots. Authentication input and selection never wait
for enrichment. Missing fields add no rows; the original action ID remains the action-accent
range, separate from the explicitly labeled policy fields. Policy publisher information is
not evidence of the identity of the process requesting authorization.

Native string admission uses a higher-ranked closure-scoped borrow: validated public
text becomes owned event text, while cookie bytes go directly into protected storage,
never an ordinary Rust `String`. The unsafe caller must still supply a valid, immutable,
NUL-terminated allocation throughout the closure; a byte limit cannot validate a pointer.
Status bytes have explicit discriminants and checked decoding; unknown bytes mean failure.

`Secret::new` preserves the lock screen's best-effort locking behavior. Authentication
uses `Secret::protected`, requiring `mlock`, `MADV_DONTDUMP`, and `MADV_WIPEONFORK`.
Removed bytes, UTF-8 encoding temporaries (including refused input), and the entire
mapping on destruction are wiped while valid. `Send` transfers sole mapping ownership;
there is no `Clone`, `Debug`, or `Sync`. Input-library copies, the character argument
and compiler register copies are not claimed to be erased. NUL-terminated native
borrows check the whole response, so an embedded NUL cannot silently cut its meaning.

The auth runtime uses `Keyboard::private_input`: XKB text is delivered through a
wipe-on-drop stack-buffer borrow, not `KeyInput::Text(String)` or a repeat-text cache.
Echo-on drawing deliberately creates ordinary public text/native rasterization copies.
`Renderer::render_transient` removes all run keys and deletes their GL textures after
each successful frame; `FontRasterizer` retains no Pango layout between calls. On a
render error the runtime destroys the renderer instead of accepting further input.
Already presented compositor buffers and freed allocator/driver/native copies cannot
be promised erased. Hidden input never reaches those rendering paths.

## Native lifecycle limitations

All listener/session objects, GTasks and signal data stay on a dedicated private
thread-default `GlibContext`. A `WakeChannel` command descriptor participates in that
context; no periodic timer or busy poll is added. The listener's two public vfuncs
are installed using queried parent layout, not copied private GObject structs.

Native `initiate`, response writes, cancel, final unref, and unregister can block.
In polkit 127, cancel reaches `kill_helper`, sends SIGTERM, and waits with blocking
`waitpid`. Terminal results are published only after session cleanup has returned.
The backend cannot promise a bounded native helper lifetime. UI shutdown timing does
not free, move, or borrow a detached worker's state.

Polkit 127 installs its **own** authority re-registration callback. Rhyven observes
`notify::owner`, marks authority loss terminal, stops admission, completes pending
tasks, and unregisters. The native owner adds no retry/reconnect loop and does not modify native
signal internals. A native re-registration can still occur during notification or
cleanup dispatch before unregister returns; this is an explicit library limitation,
not a claimed prevention guarantee.

After successful cleanup, the outer runtime may rebuild an entirely fresh session with
five retry delays: 1, 2, 4, 8 and 16 seconds. Backoff happens with no live UI or native
session, not in the event loop. Only observed authority loss enables recovery; initial
registration failure does not compete with another agent. Subsequent registration
failures consume that same budget, and a brief successful registration does not reset it.
At least 60 seconds registered before the next authority loss starts a fresh budget.
Exhaustion, stalled cleanup, startup timeout, and fatal display/backend errors exit.
No credentials, request IDs, native cookies, queued events or retained cards cross attempts.
Registration, recovery, presentation interruptions and final errors use the normal Rhyven
log (`polkit.*` keys); they contain no authentication payloads and remain available when
the compositor sends stderr to `/dev/null`.

Deterministic tests cover output/input loss, refusal while presentation is unavailable,
late prompts during cancellation, terminal acknowledgement followed by a fresh request,
and recovery backoff/exhaustion. They do **not** reproduce physical suspend/resume or
validate live authority restart, GPU teardown or native re-registration on polkit 128.

`POLKIT_DEBUG` enables native session logging including cookies. `G_DBUS_DEBUG` can
print complete D-Bus messages/payloads, including authentication cookies. Both must
be absent before native initialization. The sanitizer only changes a `Command`'s
environment; the CLI performs the re-exec only for this command. This does
not claim to suppress arbitrary diagnostics from a compromised/misbehaving native
library or authentication module.

## ABI evidence and non-interactive tests

Verified installed polkit headers/version: `polkit-agent-1` and `polkit-gobject-1`
127. Header tests compile static assertions against the installed headers without
linking/running a helper, checking listener sizes/vfunc offsets and API signatures.
Other tests construct native GObjects, emit synthetic signals, and complete local
GTasks on a private context. They never register with an authority or initiate a
helper session. Model and storage tests need neither D-Bus nor a compositor.

Primary evidence (independent Rust implementation; no upstream implementation copied):

- [polkit 127 listener](https://github.com/polkit-org/polkit/blob/127/src/polkitagent/polkitagentlistener.c):
  `auth_agent_handle_begin_authentication`, `server_init_sync`, `on_notify_authority_owner`, `auth_cb`.
- [polkit 127 session](https://github.com/polkit-org/polkit/blob/127/src/polkitagent/polkitagentsession.c):
  signal signatures, `polkit_agent_session_initiate`, `complete_session`, `kill_helper`, response writes.
- Installed `polkitagentlistener.h`, `polkitagentsession.h`, `polkitunixsession.h`,
  `polkitunixuser.h`, `polkiterror.h`; GLib `gtype.h`, `gobject.h`, `gsignal.h`, `gtask.h`.
- Installed `polkitauthority.h`, `polkitactiondescription.h`, GIO `gdbusconnection.h`,
  and `org.freedesktop.Accounts.User.xml`; header compilation checks the added async
  signatures and bus flags without running a service call. API ownership/context evidence:
  [PolkitAuthority](https://polkit.pages.freedesktop.org/polkit/PolkitAuthority.html) and
  [GIO asynchronous calls](https://docs.gtk.org/gio/method.DBusConnection.call.html).
- Wayland's generated `/usr/include/wayland-client-protocol.h` constructors and
  [interface versioning](https://wayland.freedesktop.org/docs/html/ch04.html): surface
  and seat children inherit the bound parent's version through `wl_proxy_get_version`.
  No protocol opcode or metadata table was duplicated in the new runtime.
- Installed upstream `stable/viewporter/viewporter.xml` and
  `staging/fractional-scale/fractional-scale-v1.xml`: existing paired constructors,
  logical destination, preferred-scale numerator, and version-1 opcode-zero destructors.
  The new consuming destructor helpers stay in `platform/wayland.rs` and reuse its
  existing tables; no ABI declarations are duplicated in the auth runtime.
- [Layer-shell output selection](https://gitlab.freedesktop.org/wlroots/wlr-protocols/-/blob/master/unstable/wlr-layer-shell-unstable-v1.xml):
  a null output delegates selection to the compositor; the recently interacted output
  is guidance, not a portable guarantee.
- [Hyprland layer creation and mapping](https://github.com/hyprwm/Hyprland/blob/main/src/desktop/view/LayerSurface.cpp):
  `CLayerSurface::create` uses `focusState()->monitor()` for an unspecified output;
  `onMap` sends the output enter before requesting keyboard focus. This is source
  evidence, not validation of the installed compositor or a complete GUI interaction.
- [GLib GDBus diagnostics](https://github.com/GNOME/glib/blob/2.86.0/gio/gdbusprivate.c):
  message/payload dumps in `_g_dbus_worker_do_read_cb` and `message_written_unlocked`.

## No-host validation selection

Do not run the unrestricted test binary under a no-authentication/no-registration
constraint. Its existing tests include real PAM requests, bus exports and live service
probes. Listing tests and compiling all targets are safe; execution uses a conservative
allowlist, not a claim that every other test is unsafe:

```sh
cargo test -- --list
cargo test --no-run
for filter in cli::tests features::authentication features::lockscreen \
  platform::polkit platform::secret::tests \
  platform::pam::tests::a_secret platform::pam::tests::a_cleared_secret \
  platform::xkb::tests platform::font::tests platform::wayland:: \
  render::tests runtime::auth_agent runtime::layer_surface \
  runtime::overlay::pump runtime::overlay::pacing runtime::input_timing \
  runtime::surface_scale shared::ui theme::; do
  timeout 120s cargo test --quiet "$filter" -- --test-threads=1 || exit 1
done
```

Everything outside those prefixes is excluded from this validation selection. In
particular: the remaining PAM checker tests; `secret_agent`/BlueZ agent exports;
notification D-Bus tests; system-bus, Wi-Fi, audio and system-service live probes;
resident/control-center integration; and compositor/GPU smoke or authentication tests.
The exact `platform::secret::tests` prefix is intentional: `platform::secret` would
also run NetworkManager secret-agent tests.

Runtime tests exercise actual input actions, bounded channel admission, terminal
clearing, pointer hit routing, focus/global-loss handling and frame eligibility.
Native tests exercise local GObjects/GTasks/signals, not real registration or helper
initiation. Renderer-cache retirement is tested through its deletion seam without
creating GL objects; Unicode wrapping uses actual Pango line ranges. These are not
proof of a complete GUI authentication interaction. An explicitly authorized isolated
compositor/authority run remains necessary before claiming runtime compatibility.

The follow-up improvements add deterministic injected-time coverage for focus before
and after first render, just-before/exact deadlines, indefinite entry after readiness,
late enter/prompt rejection, terminal clearing and stalled cancellation. Pointer tests
exercise the production capability policy with substituted ownership effects, including
dependent-first retirement, duplicate loss and fresh pointer allocation; no token is
passed to native destruction. Native regressions exercise the actual authority callback
without registration, every status roundtrip/unknown byte, null/empty/boundary/invalid
UTF-8 string admission, and owned prompt text after its original native input is freed.
These are follow-up improvements, not formal review approval.

The production native loop now delegates each turn to `Scheduling::turn`. Local tests
exercise that same request publication, command routing, synchronous signal reduction,
session retirement, GTask completion, terminal delivery and acknowledgement fence. Only
native session initiation and response I/O are replaced with synthetic signal emission on
non-initiated local objects. Tests cover coalesced wakes, queued response cleanup, full
command/event/terminal slots and exact acknowledgement identity. Their request factory
supplies an incoming native-owned task directly: it does not prove authority registration
or the listener's external D-Bus admission. No helper is started.

Fractional tests substitute only constructors/destruction and surface allocation where
necessary; they exercise paired admission, partial-construction cleanup, logical configure
destinations, stale preference rejection, buffer budgets, removal of either global and
presentation rebuilding without native retry. Caps Lock tests install a synthetic XKB
keymap through a real transferred file descriptor. None of these tests creates an EGL
context, sends requests to a compositor or proves visual/live protocol compatibility.

Enrichment tests use the production scheduling reducer with fake I/O dispatch, local GTask
completion and cancellables, synthetic GVariants and bounded native-string/list fixtures.
They cover lookup refusal, timeout, cancellation, replacement, stale completions, UID/action
matching, queue limits, sanitation, numeric fallback and omitted rows. They never acquire a
bus, enumerate an authority, contact AccountsService or start authentication. This validates
local behavior and ABI signatures, not actual service availability or end-to-end integration.

## Bounded synthetic conversation harness

Run the non-GUI fixture directly:

```sh
timeout 120s cargo test --quiet runtime::auth_agent::fake_conversation -- --test-threads=1
```

The tests in `src/runtime/auth_agent/fake_conversation.rs` cover:

- Request event admission and initial identity selection, synthetic configure/presentation
  and focus, hidden then echo-on prompts, one-use submission, identity-generation restart,
  stale-prompt rejection, cancellation, terminal acknowledgement and the next request.
- Authenticated terminals close immediately; failed attempts keep the outer request
  pending. Failure after a delivered response automatically admits one next-generation
  session, whose real prompt alone enables fresh empty input with the error still visible.
  Cancellation works after failure, during preparation and after response.
  Neither path retries a completed task or leaves a success surface. Neither result
  is interpreted as privileged-operation success; the fixture performs no such operation.
- Initial-focus timeout after synthetic presentation clears input, waits for cancellation
  completion and allows the following request after the actual acknowledgement is observed.
- Prompt/submission, identity change and keyboard blur retire hover and caret state through
  the real runtime transitions, using the same fake backend and no native registration.
- Terminal service/resource failures release admission while preserving their error card.
  Replacement opens fresh request-local state; stale prompts cannot restore the old input.
  Dismissal preserves a new request queued after acknowledgement and never acknowledges twice.

| Boundary | Executed or substituted |
| --- | --- |
| Runtime | Real `backend_events_with`, model, actions, input-fragment insertion, cancellation, deadlines and terminal cleanup |
| Backend | `cfg(test)` channel/eventfd fixture; fixed fake events and outcomes, no native owner thread |
| Admission fence | Simulated backend checks the real UI acknowledgement atomic; terminal send alone does not reopen admission |
| Input | Fixed `fixture` text replaces XKB delivery; real protected `Response` insertion, echo access and destruction |
| Surface | Test closure substitutes creation/configure with logical dimensions and readiness; all native handles remain null |
| Presentation | Explicit synthetic first-frame success; no `draw`, renderer, EGL/GLES resources, buffer or pixels |

There is no invocation of `run`, `run_session`, `Agent::start`, native registration,
session initiation or PAM in this path, and no production `--demo` route. Every sequence
uses nonblocking channel operations, injected time and at most 32 event turns. Tests end
only after the expected number of openings, an empty dialog and queues, a cleared deadline,
and a ready fake backend. The command timeout bounds the entire test process independently.
These tests are included by the existing `runtime::auth_agent` allowlist prefix.

Local native tests exercise `advance_attempt` and `select_with` using real GTasks,
cancellables and PolkitAgentSession objects with synthetic signals. Only the initiate
call is substituted, so no helper starts. They verify task retention across failure,
next-generation selection, synchronous response-completion eligibility, duplicate refusal, request-wide event budgets,
cancellation precedence, authority loss and exactly-once outer completion.

`interaction_tests.rs` adds deterministic caret deadlines/reset, frame-blocked redraw,
presented-layout hover, pointer-enter/leave serial invalidation, absent cursor-shape,
per-request output selection and constrained Pango mask/echo caret checks at scales 1, 2
and 8. Output effects use address tokens only in pure policy tests; none reach native
destruction. These tests do not prove monitor placement, cursor appearance or blinking
pixels in a live session.

This is **synthetic conversation coverage, not GUI end-to-end validation**. It does not
exercise native worker admission, a helper conversation, real keymap/focus delivery,
Wayland configure acknowledgements, rendering, compositor cleanup or privileged operations.

### Remaining isolated GUI prerequisites

No opt-in GUI fixture entry point is implemented, so there is no supported GUI fixture
command to run yet. Preparing one is separate work: a test-only fake-backend startup path
must replace native registration before allowing real Wayland/EGL effects. It must require
an explicitly supplied private compositor socket in a newly created owned directory,
scrub inherited `WAYLAND_SOCKET`, reject default/live-session display fallback, render a
clear Fake/Test title, and have bounded readiness, exit and cleanup. The parent must review
the exact invocation and cleanup before any compositor or panel is launched.

Read-only executable discovery found `/usr/bin/Hyprland`; `sway`, `weston`, `cage` and
`wayland-info` were not found on this machine's PATH. Availability alone does not establish
headless support or isolation. Official documentation and private-socket/protocol support
must be checked before proposing a compositor command. No compositor was launched.
