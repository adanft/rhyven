# Native authentication agent

`rhyven polkit` is an optional, separately invoked, long-lived unprivileged agent.
It registers through native libpolkit for this process's Unix session. It is not part
of the resident service, does not claim an overlay control slot, and does not replace
another agent. Nothing starts it automatically; no installer, service unit, policy,
or lock-screen PAM stack is changed. Runtime authentication and compositor behavior
have **not** been verified against a live authority or GUI session.

The polkit DSOs are eagerly linked. They must be installed for **every** command in
this binary to load, even if the optional agent command is never invoked. Optional
agent startup is not optional dynamic-loader dependency resolution.

## Interaction and display support

- The panel uses the selected theme, a generic shield/title, the supplied message,
  numeric selected Unix identity, actual prompt/echo mode, notices, and Cancel/Continue.
  The action ID is included in the scrollable explanation, without markup or vendor icons.
- Tab/Shift+Tab move focus. Up/Down on the identity selector cycle only offered users;
  it is not a focus stop for a single identity. Elsewhere Up/Down and the wheel scroll
  Pango-wrapped explanation/prompt lines. Clicking the identity cycles choices.
- Enter submits once after queue admission. Backspace removes whole characters.
  Physical-key repeat uses one-shot deadlines, not cached credential text. Clipboard,
  paste, cut, selection export, and general TextEditor state are not used.
- Hover is independent of keyboard focus and uses the last presented card geometry.
  Cancel, Continue, the multi-identity selector and the editable response field provide
  feedback. A waiting/submitted field and Continue are inert without a current response.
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
- Escape/Cancel clear input and remove the surface on the next event-loop turn while
  native cancellation finishes. Terminal completion clears queued stale events before
  acknowledgement. There is no success toast or automatic failed-session retry.
- One full-output backdrop absorbs outside clicks without dismissal or click-through.
  Only that output is covered. Each new request creates a layer role with a null output,
  exactly as the launcher does. Hyprland selects the focused monitor at role creation;
  layer rules may override compositor placement. This is not a portable focused-monitor
  guarantee: other compositors choose their own output under layer-shell's null-output
  policy. There is no IPC request, worker, startup snapshot or registry-order guess.
  The first `wl_surface.enter` identifies the output among at most 16 bound outputs.
  An initial empty-input frame allows mapping; keyboard/click input waits for a frame
  at that output's validated integer scale. No enter/corrected frame within the existing
  five-second presentation deadline is a failure, not an indefinite wait. Later focus
  changes do not retarget the request; entering a different output fails closed.
- Required: `wl_compositor` version 3, layer-shell, a keyboard seat and an output.
  Globals bind at the supported/advertised minimum. Integer scaling supports 1–8;
  buffers are bounded to 16384 per dimension and 64 Mi pixels. Fractional scaling is
  not implemented here. Layout requires at least 220 by 224 logical pixels; smaller
  outputs are refused rather than hiding the controls. The panel clamps to 480 pixels.
   Cursor-shape support is optional; without it pointer appearance is compositor-dependent,
  while keyboard operation remains available.
- Initial absence of keyboard focus is tolerated for five seconds from opening the
  surface. If a first frame was drawn but focus never arrived, that request is cancelled,
  input/repeat are cleared, and the surface is removed; the healthy agent stays alive.
  A real enter followed by leave still clears/cancels. Pointer loss retires the cursor
  device before the pointer, clears its position, and cancels only an active request;
  idle keyboard operation survives. Regain creates a fresh pointer and lazily creates
  a new cursor device on enter. Cursor destruction sends the existing protocol request;
  pointer retirement is local because the protocol boundary has no version-aware release
  helper. Its server resource remains until connection teardown, not reused on regain.
  Keyboard loss, active-output removal, required-global removal, renderer failure,
  or Wayland loss remain fatal. Recovery
  after a fatal failure is a fresh invocation, never an in-process connection rebuild.

This is **not a secure desktop or a session lock**. It uses ordinary compositor-managed
layer-shell focus, without Hyprland's dismiss-on-grab mechanism.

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
   Identity presentation is numeric; NSS names, avatars and icon/vendor metadata are
   deliberately not loaded. Identity changes increment the session generation.
5. For a prompt create `Response::new(echo)`. Edit characters directly, never through
   a `String`/TextEditor. Hidden responses expose no echo text. A successful queue send
   transfers the response owner; only then call `Conversation::submitted`. A refused
   send returns ownership. Replace/wipe input on identity change, cancel, or terminal.
6. On terminal, discard stale events/input for that request before acknowledging its
   ID. No new request is admitted until acknowledgement. Helper authentication success
   is **not** evidence that the privileged operation succeeded.
7. Use a bounded `shutdown(Duration)` outside live rendering. `false` means cleanup is
   still in progress. Drop never joins. The worker owns all callback data and native
   objects even after the caller leaves; the dedicated process must exit on a terminal
   backend failure or shutdown timeout rather than start another worker.

The runtime implements five-second Wayland barrier and registration deadlines. Each
request has separate presentation and initial-focus obligations, both due five seconds
after opening. Missing configure/first render is fatal even if focus arrived. Initial
focus timeout after presentation cancels only the request. Cancellation has its own
five-second terminal wait, never extended by duplicate cancellation or late enter.
Late prompts cannot restore input while cancelling. Terminal cleanup discards queued
events and acknowledges the request before admission resumes; only non-secret request
metadata remains in the dialog during the cancellation wait. Once both first frame and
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
| Active requests | One, including the terminal acknowledgement interval; others fail |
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

These are **Rhyven callback admission, retained-state, and queue bounds**. Native
libpolkit/GLib allocate full D-Bus metadata/identity lists and helper lines before
calling Rhyven. Those preceding allocations and library/kernel credential copies are
outside this guarantee. Native transport is trusted, not replaced or intercepted.
In addition, the public `polkit_details_get_keys` API allocates a complete native
temporary key vector during admission, before its 32-entry limit can be checked;
Rhyven frees that vector on every path. There is no public bounded iterator in this
API. This native allocation/free work is also outside Rhyven's allocation bound and
stays on the worker, never the rendering thread.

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
tasks, and unregisters. It adds no retry/reconnect loop and does not modify native
signal internals. A native re-registration can still occur during notification or
cleanup dispatch before unregister returns; this is an explicit library limitation,
not a claimed prevention guarantee.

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
- Wayland's generated `/usr/include/wayland-client-protocol.h` constructors and
  [interface versioning](https://wayland.freedesktop.org/docs/html/ch04.html): surface
  and seat children inherit the bound parent's version through `wl_proxy_get_version`.
  No protocol opcode or metadata table was duplicated in the new runtime.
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

## Bounded synthetic conversation harness

Run the non-GUI fixture directly:

```sh
timeout 120s cargo test --quiet runtime::auth_agent::fake_conversation -- --test-threads=1
```

The four tests in `src/runtime/auth_agent/fake_conversation.rs` cover:

- Request event admission and initial identity selection, synthetic configure/presentation
  and focus, hidden then echo-on prompts, one-use submission, identity-generation restart,
  stale-prompt rejection, cancellation, terminal acknowledgement and the next request.
- Both authenticated and rejected terminals clear the dialog and acknowledge the request
  without emitting another command, retrying, or leaving a success surface. Neither result
  is interpreted as privileged-operation success; the fixture performs no such operation.
- Initial-focus timeout after synthetic presentation clears input, waits for cancellation
  completion and allows the following request after the actual acknowledgement is observed.
- Prompt/submission, identity change and keyboard blur retire hover and caret state through
  the real runtime transitions, using the same fake backend and no native registration.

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
These four tests are included by the existing `runtime::auth_agent` allowlist prefix.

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
