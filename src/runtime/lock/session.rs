//! The Wayland session that holds the lock.
//!
//! A sibling of the overlay session rather than a kind of one. An overlay is a layer-shell surface
//! the compositor lets other clients through around, and every part of its life is about being
//! dismissed: an outside press, a second invocation, a focus grab cleared. A lock surface is the
//! opposite of all of that. It has its own role, the compositor routes every key to it and
//! nothing else, and the only ways out are the password and the compositor taking the lock away.
//! What the two genuinely share — the keyboard and its repeat, the poll transaction, render
//! eligibility, a bound global beside its registry name — is imported from where it already lives.
//!
//! One model serves every output, because there is one password being typed and one message to
//! show about it. Each output owns its own size, its own scale, its own renderer and its own
//! frame pacing, because those are facts about a screen rather than about the session.

use super::clock;
use super::keys;
use super::surfaces::LockOutput;
use crate::features::lockscreen::layout::Layout;
use crate::features::lockscreen::model::{Effect, Event, Lockscreen};
#[cfg(test)]
use crate::features::lockscreen::scene::scene;
use crate::features::lockscreen::scene::scene_in;
use crate::platform::icon::IconPixels;
use crate::platform::log::{self, Log};
use crate::platform::pam::Authenticator;
use crate::platform::wallpaper_worker::{WallpaperRequest, WallpaperWorker};
use crate::platform::wayland::*;
use crate::render::{RenderScene, Renderer};
use crate::runtime::overlay::input::SessionInput;
use crate::runtime::overlay::pump::{PumpSource, SessionPump};
use crate::runtime::overlay::registry::Bound;
use crate::runtime::overlay::{OverlayScene, SessionInputEvent, physical_images, physical_text};
use crate::runtime::surface_scale::{SurfaceScale, select_surface_scale};
use crate::theme::Theme;
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::time::Duration;

/// What a `finished` means, given whether this lock ever covered anything and whether the guard
/// had led this process to expect another lock.
///
/// The protocol does not say *why* it refused, so the only honest way to read a refusal is what
/// this process already knew. A guard held by somebody else is the one case where a refusal was
/// predicted, and predicting it is the whole reason the guard is consulted at all. Every other
/// refusal — no permission to be a lock client, a protocol error, a connection that died before
/// `locked` — leaves the screen uncovered while looking exactly the same from here, and reporting
/// that as an ordinary end is how a machine suspends with a desktop on show.
fn finished_means(covered: bool, expected_another: bool) -> Ending {
    match (covered, expected_another) {
        // A live lock taken away. Not a failure of this process, and not a screen left covered:
        // the protocol has this side answer with `unlock_and_destroy`, and the compositor has
        // already stopped treating the session as locked. Reporting it as `Failed` told the
        // resident the screen was still covered with no prompt on it, and the resident — rightly,
        // for that reading — left `LockedHint` at true for the rest of the session while the
        // desktop was in plain view.
        (true, _) => Ending::Revoked,
        (false, true) => Ending::Declined,
        (false, false) => Ending::Failed,
    }
}

/// How the session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// The password was accepted and the session was unlocked.
    Unlocked,
    /// The compositor answered `finished` before it ever said `locked`, and the guard had already
    /// said another process holds it. Nothing was covered and nothing was taken away: this is the
    /// answer a second `rhyven lock` expects, and the only shape of refusal that is ordinary.
    Declined,
    /// The compositor ended a live lock. The session is open — this side answered with
    /// `unlock_and_destroy`, as the protocol asks — but not because a password was accepted, so
    /// it is worth a line of its own in the log. Whoever reads `LockedHint` must see it cleared.
    Revoked,
    /// The connection failed, or the compositor refused a lock nobody predicted it would.
    Failed,
}

/// Which request, if any, lets go of a lock that is ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LetGo {
    /// `destroy`: valid only before `locked`, when nothing was ever covered.
    Destroy,
    /// `unlock_and_destroy`: valid only after `locked`, and it opens the session.
    Unlock,
    /// Nothing at all. The lock object dies with the process, and a compositor that never heard
    /// `unlock_and_destroy` keeps the session locked — which is the point.
    Nothing,
}

/// What to send when a lock ends.
///
/// `locked` decides what is *valid*: before it, `unlock_and_destroy` is `invalid_unlock`; after
/// it, `destroy` is `invalid_destroy`. Why the lock is ending decides what is *right*. A session
/// this shell is walking away from for its own reasons — a renderer that failed, a connection
/// that dropped — must not be opened by that failure, and the protocol's own guarantee is what
/// makes saying nothing the safe answer: a lock whose client disappears stays locked.
fn let_go(locked: bool, ending: Ending, finished: bool) -> LetGo {
    match (locked, ending, finished) {
        // Nothing was ever covered, so this is the only valid request and it costs nothing.
        (false, _, _) => LetGo::Destroy,
        // The password was accepted. This is the one path that opens a session.
        (true, Ending::Unlocked, _) => LetGo::Unlock,
        // The compositor decided the lock is over and asks for exactly this request; it has
        // already stopped treating the session as locked.
        (true, _, true) => LetGo::Unlock,
        // Locked, and ending for this shell's own reasons. The screen stays covered.
        (true, _, false) => LetGo::Nothing,
    }
}

/// What a frame that failed on one output costs the session.
///
/// Never the session itself, which is the whole point. A lock that ends because one screen could
/// not be drawn on takes with it the only process that can accept the password, while the
/// compositor — correctly — keeps the session covered: the user is left with a blank screen, no
/// prompt anywhere, and a TTY as the only way back in. A GPU reset, a context lost, or an EGL
/// initialization that fails on a second head are all transient enough that the right answer is
/// to stop drawing on that one output and keep the prompt up on the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterFailure {
    /// Another screen still carries the prompt. This one is simply not drawn on.
    KeepDrawing,
    /// That was the last one. The session still stays: the screen is covered either way, and an
    /// output arriving or a configure landing later can put the prompt back.
    NothingLeftToDrawOn,
}

/// What to do once a failing output has been taken out of the drawing set.
fn after_failure(drawable_left: usize) -> AfterFailure {
    if drawable_left > 0 {
        AfterFailure::KeepDrawing
    } else {
        AfterFailure::NothingLeftToDrawOn
    }
}

/// How long a frame callback may go unanswered before this session stops believing in it.
///
/// A compositor answers `wl_surface.frame` on its next repaint, so a second is not a slow frame —
/// it is a frame that is never coming. Long enough that no real display can be mistaken for one,
/// short enough that nobody typing has time to notice the field went quiet.
const FRAME_DEADLINE: Duration = Duration::from_secs(1);

/// How far the wait between attempts is allowed to double.
///
/// Only a guard on the arithmetic. Sixteen thousand seconds is four and a half hours, and
/// nothing that has waited that long is going to be rescued by waiting a little less.
const MAX_STALL_SHIFT: u32 = 14;

/// How long a screen already given up on waits before it is drawn again.
///
/// Doubling from the deadline itself, so the silences land at one, three, seven, fifteen and
/// thirty-one seconds and onwards. That shape is chosen by the two things that actually happen.
///
/// A machine coming back from a suspend needs several seconds before its GPU answers anything —
/// the first five attempts all fall inside the first half-minute, which is why one attempt was
/// not enough and why the screen stayed the compositor's own blank until a key or a configure
/// arrived. A screen blanked for the night needs the opposite: fourteen attempts fit in eight
/// hours, the last of them four and a half hours in, where a fixed second would have spent
/// thousands of renders on a picture nobody was looking at.
fn stall_wait(attempts: u32) -> Duration {
    FRAME_DEADLINE * (1_u32 << attempts.min(MAX_STALL_SHIFT))
}

/// Whether a screen whose frame callback went unanswered has earned another attempt.
///
/// This is the lock's recovery from a suspend. An output that is blanked while a callback is
/// outstanding never gets its `done`: the compositor drops it, and `frame_done` is the only
/// thing that hands render eligibility back. Without this the screen the machine woke up on
/// would take no more characters, show no more failure messages and never repaint its clock —
/// for the rest of the lock, with the session still covered and the password still required.
///
/// Each attempt waits longer than the last, so the retries are dense where a resume needs them
/// and rare where nothing is watching. A key, a configure or the turn of the minute says there
/// is something new on the screen and starts the waiting over.
fn frame_recovery_due(submitted: Option<Duration>, attempts: u32, now: Duration) -> bool {
    submitted.is_some_and(|since| now.saturating_sub(since) >= stall_wait(attempts))
}

/// Whether the account's name and portrait may be read now.
///
/// Only once the compositor says the session is locked *and* a frame has actually reached a
/// screen. Both halves matter: `locked` is the compositor's word that nothing else is visible,
/// and the painted frame is this shell's own — a reading taken between them would block with the
/// lock screen still blank.
fn may_decorate(locked: bool, painted: bool, decorated: bool) -> bool {
    locked && painted && !decorated
}

/// The size to ask the decoder for, in buffer pixels.
///
/// Buffer rather than logical: decoded at the logical size, a picture on a doubled display is
/// magnified by the renderer to fill twice the pixels it holds, which is the soft result the
/// whole scale path exists to avoid. Clamped to the surface so a bounds larger than the screen
/// cannot ask for a decode larger than the screen.
fn decode_size(logical: (f32, f32), scale: f32, buffer: (i32, i32)) -> (i32, i32) {
    let physical = |edge: f32, limit: i32| {
        let wanted = edge * scale;
        if !wanted.is_finite() {
            return 1;
        }
        (wanted.ceil() as i32).clamp(1, limit.max(1))
    };
    (physical(logical.0, buffer.0), physical(logical.1, buffer.1))
}

/// What a finished decode means for the portrait waiting on one.
///
/// The portrait is handed to the model only once its reader has decoded it, because the model
/// draws a ring around whatever it is given and a ring around a picture that never arrives is a
/// hole where a person should be. A refusal — gone, a link, past the reader's limit, not an image
/// — ends the wait with nothing, and the placeholder stays. A decode of anything else leaves the
/// wait as it was.
fn settle_portrait(
    waiting: &mut Option<PathBuf>,
    decoded: &Path,
    drawable: bool,
) -> Option<PathBuf> {
    if waiting.as_deref() != Some(decoded) {
        return None;
    }
    let portrait = waiting.take();
    portrait.filter(|_| drawable)
}

/// A picture the worker has decoded, kept by the path it came from.
struct Decoded {
    source: PathBuf,
    pixels: Arc<IconPixels>,
}

/// Everything the lock owns for as long as it is held.
pub(super) struct LockSession {
    model: Lockscreen,
    authenticator: Authenticator,
    theme: Theme,
    language: crate::shared::i18n::Language,
    display: *mut wl_display,
    egl: crate::render::EglSession,
    registry: *mut wl_registry,
    compositor: Bound<wl_compositor>,
    seat: Bound<wl_seat>,
    keyboard: *mut wl_keyboard,
    viewporter: Bound<wp_viewporter>,
    fractional_scale_manager: Bound<wp_fractional_scale_manager_v1>,
    lock_manager: Bound<ext_session_lock_manager_v1>,
    lock: *mut ext_session_lock_v1,
    /// Whether `locked` has arrived. Before it, nothing typed is kept and the lock may only be
    /// destroyed; after it, `destroy` is a protocol error and `unlock_and_destroy` is the only
    /// request that lets go.
    locked: bool,
    /// Whether the compositor sent `finished`, which is its own decision that the lock is over.
    /// Told apart from this shell's own failures because the two must end differently.
    finished: bool,
    outputs: Vec<LockOutput>,
    input: SessionInput,
    /// Rate-limited diagnostics, for the things that can recur many times a second.
    log: Log,
    pump: Option<SessionPump>,
    /// Absent when the decoder thread could not be started: the lock screen then shows its floor
    /// and its words, which is the whole of it minus the picture.
    images: Option<WallpaperWorker>,
    decoded: Vec<Decoded>,
    /// Sources already asked for, so a decode is not requested again on every frame.
    requested: Vec<PathBuf>,
    /// The wall-clock second the shown reading stops being right.
    ///
    /// A wall-clock instant rather than one on the session's own elapsed-time clock, and that is
    /// the whole of the suspend fix. The turn of the minute belongs to the wall; a target set
    /// against elapsed time is a target the machine stops approaching the moment it is suspended,
    /// and a lock screen left overnight would wake showing the hour it went to sleep at.
    next_minute: u64,
    /// Reads the account's name and portrait. Held rather than called, so the round trip it makes
    /// cannot happen before the screen is covered.
    decorate: fn() -> super::Identity,
    /// Whether that reading has been taken. Once only, however it answered.
    decorated: bool,
    /// The portrait that reading named, waiting on its decode. Not the model's until the decoder
    /// has read it, so nothing on this thread ever looks at its file.
    portrait: Option<PathBuf>,
    /// Whether a frame has reached a screen yet.
    painted: bool,
    /// Whoever is waiting to hear that the screen is covered. Absent when nobody asked, which is
    /// every lock a person started by hand.
    ready: Option<super::Ready>,
    running: bool,
    ending: Ending,
    /// What the guard said before this process connected: whether a refusal was predicted.
    expected_another: bool,
    failure: Option<String>,
    registry_listener: RegistryListener,
    seat_listener: SeatListener,
    keyboard_listener: KeyboardListener,
    output_listener: OutputListener,
    lock_listener: SessionLockListener,
    lock_surface_listener: SessionLockSurfaceListener,
    frame_listener: CallbackListener,
    fractional_scale_listener: FractionalScaleListener,
}

impl LockSession {
    /// Takes ownership of an already-forked checker and the screen it will draw.
    ///
    /// The checker arrives from outside because the fork that made it had to happen before this
    /// process connected to anything, and a constructor that could make one would be a
    /// constructor that could be called too late.
    pub(super) fn new(
        model: Lockscreen,
        authenticator: Authenticator,
        theme: Theme,
        decorate: fn() -> super::Identity,
        ready: Option<super::Ready>,
        expected_another: bool,
    ) -> Self {
        let mut egl = crate::render::EglSession::default();
        egl.set_ui_font_family(
            crate::platform::preferences::session_config()
                .font_family()
                .map(str::to_owned),
        );
        Self {
            model,
            authenticator,
            theme,
            language: crate::shared::i18n::Language::En,
            display: ptr::null_mut(),
            egl,
            registry: ptr::null_mut(),
            compositor: Bound::absent(),
            seat: Bound::absent(),
            keyboard: ptr::null_mut(),
            viewporter: Bound::absent(),
            fractional_scale_manager: Bound::absent(),
            lock_manager: Bound::absent(),
            lock: ptr::null_mut(),
            locked: false,
            finished: false,
            outputs: Vec::new(),
            // The lock's claim on the keyboard is the protocol's: while the session is locked
            // the compositor gives input to nothing else, so a key that reaches this process is
            // this process's by construction rather than by permission.
            input: SessionInput::for_session_lock(),
            log: Log::default(),
            pump: None,
            images: WallpaperWorker::new().ok(),
            decoded: Vec::new(),
            requested: Vec::new(),
            next_minute: 0,
            decorate,
            decorated: false,
            portrait: None,
            painted: false,
            ready,
            running: true,
            ending: Ending::Failed,
            expected_another,
            failure: None,
            registry_listener: RegistryListener {
                global: registry_global,
                global_remove: registry_remove,
            },
            seat_listener: SeatListener {
                capabilities: seat_capabilities,
                name: seat_name,
            },
            keyboard_listener: KeyboardListener {
                keymap: keyboard_keymap,
                enter: keyboard_enter,
                leave: keyboard_leave,
                key: keyboard_key,
                modifiers: keyboard_modifiers,
                repeat_info: keyboard_repeat_info,
            },
            output_listener: OutputListener {
                geometry: output_geometry,
                mode: output_mode,
                done: output_done,
                scale: output_scale,
                name: output_name,
                description: output_description,
            },
            lock_listener: SessionLockListener {
                locked: lock_locked,
                finished: lock_finished,
            },
            lock_surface_listener: SessionLockSurfaceListener {
                configure: lock_surface_configure,
            },
            frame_listener: CallbackListener { done: frame_done },
            fractional_scale_listener: FractionalScaleListener {
                preferred_scale: fractional_preferred_scale,
            },
        }
    }

    pub(super) const fn with_language(mut self, language: crate::shared::i18n::Language) -> Self {
        self.language = language;
        self
    }

    /// Connects, locks, and runs until the session is unlocked or the lock is taken away.
    pub(super) fn run(mut self) -> Result<Ending, String> {
        // SAFETY: `self` stays pinned on this stack for the whole loop, and every callback below
        // is registered with a pointer to it.
        unsafe {
            self.display = wl_display_connect(ptr::null());
            if self.display.is_null() {
                return Err("unable to connect to the Wayland compositor".into());
            }
            // The clock that counts a suspend. The turn of the minute is a wall-clock deadline,
            // and a timer that stops with the machine would come back still owing the whole
            // interval it slept through — the lock would wake showing the hour it went down at.
            self.pump = Some(SessionPump::across_suspend()?);
            self.registry = display_get_registry(self.display);
            if self.registry.is_null() {
                return Err("unable to create the Wayland registry".into());
            }
            let data = (&mut self as *mut Self).cast();
            add_listener(self.registry.cast(), &self.registry_listener, data)?;
            // Twice: the first brings the globals, the second brings each output's own events up
            // to its `done`, which is when an output is coherent enough to be given a surface.
            if wl_display_roundtrip(self.display) < 0
                || wl_display_roundtrip(self.display) < 0
                || !self.running
            {
                return Err(self
                    .failure
                    .take()
                    .unwrap_or_else(|| "Wayland interface discovery failed".into()));
            }
            if !self.compositor.is_bound() {
                return Err("the compositor does not offer wl_compositor".into());
            }
            if !self.lock_manager.is_bound() {
                // Nothing has been covered at this point, and nothing will be: saying so beats
                // showing a window that looks like a lock screen and is not one.
                return Err("this compositor does not implement ext-session-lock-v1".into());
            }
            self.lock = session_lock_manager_lock(self.lock_manager.proxy());
            if self.lock.is_null() {
                return Err("unable to ask the compositor to lock the session".into());
            }
            if add_listener(self.lock.cast(), &self.lock_listener, data).is_err() {
                session_lock_destroy(self.lock);
                self.lock = ptr::null_mut();
                return Err("unable to register the session-lock listener".into());
            }
            self.create_missing_surfaces(data);
            self.tick_clock();
            self.event_loop();
            self.finish();
        }
        match self.failure.take() {
            Some(failure) => Err(failure),
            None => Ok(self.ending),
        }
    }

    /// Notes something the lock carries on through.
    ///
    /// Once the screen is covered, almost nothing is worth ending for: a session that stops
    /// takes the only prompt with it and leaves the compositor's blank fallback behind, so a
    /// lost seat, a refused keymap or an output that could not be dressed costs exactly itself.
    fn degrade(&self, reason: &str) {
        log::line(log::Level::State, "lock", reason);
    }

    /// Ends the session. Only for what genuinely cannot go on: no timer, a poll that failed, a
    /// connection that dropped — the things that leave nothing to degrade to. Losing a global is
    /// never one of them once the screen is covered.
    fn fail(&mut self, message: impl Into<String>) {
        if self.failure.is_none() {
            self.failure = Some(message.into());
        }
        self.ending = Ending::Failed;
        self.running = false;
        self.input.cancel();
        if let Some(pump) = &self.pump {
            pump.disarm();
        }
    }

    /// Gives every described output without one a lock surface.
    ///
    /// Driven by each output's `done` rather than by its bind, because a surface configured
    /// against half-arrived properties would be sized from them.
    unsafe fn create_missing_surfaces(&mut self, data: *mut c_void) {
        // Without either of these there is nothing to make a surface out of. The lock already
        // made is unaffected, so this is a screen that goes undressed rather than a lock ending.
        if self.lock.is_null() || !self.compositor.is_bound() {
            return;
        }
        for index in 0..self.outputs.len() {
            if !self.outputs[index].wants_surface() {
                continue;
            }
            // SAFETY: the compositor and lock proxies are live, and the output has no surface.
            if let Err(error) = unsafe { self.create_surface(index, data) } {
                // One screen left undressed is one screen the compositor paints its own colour
                // over; ending here would take the prompt off every other one. Forgetting the
                // description makes this output's next `done` the retry.
                self.outputs[index].described = false;
                self.degrade(&format!("this output has no lock surface: {error}"));
            }
        }
    }

    /// # Safety
    /// The compositor, the lock, and this output's proxy must all be live.
    unsafe fn create_surface(&mut self, index: usize, data: *mut c_void) -> Result<(), String> {
        let output = self.outputs[index].proxy;
        // SAFETY: the compositor is bound and live for this session.
        let surface = unsafe { compositor_create_surface(self.compositor.proxy()) };
        if surface.is_null() {
            return Err("unable to create a surface for the lock".into());
        }
        // SAFETY: the lock is live, the surface has no role yet, and this output has no lock
        // surface — which is what makes this its one and only.
        let lock_surface = unsafe { session_lock_get_lock_surface(self.lock, surface, output) };
        if lock_surface.is_null() {
            // SAFETY: the surface was just created here and carries no role.
            unsafe { proxy_destroy(surface.cast()) };
            return Err("unable to give the lock a surface on this output".into());
        }
        // SAFETY: the lock surface is live and this listener outlives it.
        if unsafe { add_listener(lock_surface.cast(), &self.lock_surface_listener, data) }.is_err()
        {
            // SAFETY: both were created immediately above and nothing else refers to them.
            unsafe {
                session_lock_surface_destroy(lock_surface);
                proxy_destroy(surface.cast());
            }
            return Err("unable to register the lock-surface listener".into());
        }
        self.outputs[index].surface = surface;
        self.outputs[index].lock_surface = lock_surface;
        // SAFETY: the surface is live and owned by this output.
        unsafe { self.sync_fractional_surface(index, data) };
        // SAFETY: same surface, and the scale it is told is this output's own.
        unsafe { self.apply_buffer_scale(index) };
        Ok(())
    }

    /// # Safety
    /// This output's surface must be live.
    unsafe fn sync_fractional_surface(&mut self, index: usize, data: *mut c_void) {
        if !self.viewporter.is_bound() || !self.fractional_scale_manager.is_bound() {
            return;
        }
        let surface = self.outputs[index].surface;
        if surface.is_null() || !self.outputs[index].viewport.is_null() {
            return;
        }
        // SAFETY: both managers are bound and the surface is live.
        let viewport = unsafe { viewporter_get_viewport(self.viewporter.proxy(), surface) };
        // SAFETY: same.
        let scale = unsafe {
            fractional_scale_manager_get_fractional_scale(
                self.fractional_scale_manager.proxy(),
                surface,
            )
        };
        // SAFETY: `scale` is checked for null before the listener is attached.
        if viewport.is_null()
            || scale.is_null()
            || unsafe { add_listener(scale.cast(), &self.fractional_scale_listener, data) }.is_err()
        {
            // SAFETY: neither has been stored, so nothing else refers to them.
            unsafe {
                proxy_destroy(viewport.cast());
                proxy_destroy(scale.cast());
            }
            return;
        }
        self.outputs[index].viewport = viewport;
        self.outputs[index].fractional_scale = scale;
    }

    /// # Safety
    /// This output's surface must be live.
    unsafe fn apply_buffer_scale(&mut self, index: usize) {
        let output = &self.outputs[index];
        let scale = select_surface_scale(
            output.integer_scale,
            !output.viewport.is_null() && !output.fractional_scale.is_null(),
            output.preferred_fractional_scale,
        );
        let changed = output.scale != scale;
        let surface = output.surface;
        let viewport = output.viewport;
        let (width, height) = (output.width, output.height);
        self.outputs[index].scale = scale;
        if !surface.is_null() {
            // SAFETY: the surface is live and the scale is at least one.
            unsafe { surface_set_buffer_scale(surface, scale.buffer_scale()) };
            if matches!(scale, SurfaceScale::Fractional(_))
                && width > 0
                && height > 0
                && !viewport.is_null()
            {
                // SAFETY: the viewport belongs to this surface and both are live.
                unsafe { viewport_set_destination(viewport, width, height) };
            }
        }
        if changed {
            self.outputs[index].compositor_spoke();
            // SAFETY: the surface is live and this only requests a frame and draws.
            unsafe { self.try_render(index) };
        }
    }

    /// Applies one event to the shared model and does what it asks.
    fn apply(&mut self, event: Event) {
        let effect = self.model.handle(event);
        self.apply_effect(effect);
    }

    fn apply_effect(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Redraw => self.redraw_everything(),
            Effect::Submit => {
                match self.authenticator.submit(self.model.password()) {
                    Some(generation) => self.model.submitted(generation),
                    // No answer is coming, and the model is told so rather than left waiting on
                    // a question nobody heard.
                    None => self.apply(Event::CheckerLost),
                }
                self.redraw_everything();
            }
            Effect::Unlock => {
                self.ending = Ending::Unlocked;
                self.running = false;
            }
            Effect::Exit => {
                self.ending = Ending::Failed;
                self.running = false;
            }
        }
    }

    /// One model behind every screen, so anything that changes it changes all of them.
    fn redraw_everything(&mut self) {
        for index in 0..self.outputs.len() {
            self.outputs[index].content_changed();
            // SAFETY: each surface is live for as long as its output is in this list.
            unsafe { self.try_render(index) };
        }
    }

    fn handle_input(&mut self, event: SessionInputEvent) {
        let SessionInputEvent::Key { input, .. } = event else {
            return;
        };
        // A key reached this process, so the seat is delivering and the screen it came from is
        // one somebody is looking at. Every screen starts its waiting over before the press is
        // read, so the answer to it is drawn now rather than at the end of a silence.
        for output in &mut self.outputs {
            output.compositor_spoke();
        }
        for event in keys::events_for(&input) {
            self.apply(event);
        }
        // Both are read after the press rather than before: Caps Lock reports the state the
        // press left behind, and a layout switch is itself a press.
        self.sync_keyboard_readings();
    }

    /// Tells the model what the keyboard currently says about itself.
    fn sync_keyboard_readings(&mut self) {
        let caps_lock = self.input.caps_lock_active();
        let layout = self.input.layout_name();
        self.apply(Event::CapsLock(caps_lock));
        self.apply(Event::Layout(layout));
    }

    /// Sets the clock to now and schedules the next change for the turn of the minute.
    fn tick_clock(&mut self) {
        let now = clock::now();
        if let Some((time, date)) = clock::reading_in(self.language, now) {
            self.apply(Event::Clock { clock: time, date });
        }
        self.next_minute = clock::next_minute_after(now);
    }

    /// When the earliest outstanding frame callback stops being believed, if any is.
    ///
    /// A screen already given up on arms its own next attempt rather than nothing, because the
    /// waits double: the loop wakes for a blanked output fourteen times in a night, not once a
    /// second, and the alternative was a screen that never drew again on its own.
    fn next_frame_deadline(&self) -> Option<Duration> {
        self.outputs
            .iter()
            .filter_map(|output| {
                output
                    .frame_since
                    .map(|since| since + stall_wait(output.stall_attempts))
            })
            .min()
    }

    /// Draws again on every screen whose frame callback was never answered.
    ///
    /// The callback is destroyed rather than left outstanding, because the compositor that
    /// dropped it will not answer it and a second one asked for beside it would break the
    /// protocol's one-at-a-time rule.
    unsafe fn recover_lost_frames(&mut self) {
        let now = self.input.now();
        for index in 0..self.outputs.len() {
            if !frame_recovery_due(
                self.outputs[index].frame_since,
                self.outputs[index].stall_attempts,
                now,
            ) {
                continue;
            }
            // Only the first attempt of a silence is worth a line. The rest are the same screen
            // still not answering, and a night of them would be a log nobody can read.
            let first = self.outputs[index].stall_attempts == 0;
            let frame = self.outputs[index].give_up_on_frame();
            // SAFETY: the callback was this output's own and nothing else refers to it now.
            unsafe { proxy_destroy(frame.cast()) };
            if first {
                self.degrade("this screen's frame went unanswered; drawing it again");
            }
            // SAFETY: the surface is live for as long as its output is in this list.
            unsafe { self.try_render(index) };
        }
    }

    /// Takes every answer the checker has ready.
    fn drain_authenticator(&mut self, revents: i16) {
        while let Some((generation, outcome)) = self.authenticator.drain_ready(revents) {
            self.apply(Event::Outcome(generation, outcome));
        }
        if self.authenticator.exited() {
            let already_told = self.model.checker_lost();
            self.apply(Event::CheckerLost);
            if !already_told {
                // Once, and only the fact: the screen already says the unlock path is gone, and
                // this is so the reason is somewhere afterwards.
                crate::platform::log::line(
                    crate::platform::log::Level::Error,
                    "lock",
                    "the password checker is gone; this lock can no longer be opened",
                );
            }
        }
    }

    /// Takes every picture the decoder finished and redraws what now has one.
    fn drain_images(&mut self) {
        let Some(images) = &self.images else {
            return;
        };
        let mut arrived = false;
        for result in images.drain() {
            let portrait = settle_portrait(&mut self.portrait, &result.path, result.pixels.is_ok());
            let Ok(pixels) = result.pixels else {
                // A picture that will not decode is simply never drawn; the floor and the words
                // are the lock screen either way.
                continue;
            };
            if !self
                .decoded
                .iter()
                .any(|decoded| decoded.source == result.path)
            {
                self.decoded.push(Decoded {
                    source: result.path,
                    pixels: Arc::new(pixels),
                });
                arrived = true;
            }
            // After the pixels are kept, so the frame that first draws the portrait has them.
            arrived |= self.model.decorate(None, portrait);
        }
        if arrived {
            self.redraw_everything();
        }
    }

    /// Asks for anything the scene names that has not been decoded yet, and hands over what has.
    ///
    /// The decode runs off this thread, so the first frame is the floor and the words rather
    /// than a wait of seconds on a photograph. An image with nothing decoded for it yet is
    /// dropped from the scene rather than passed to the renderer, which would decode it here.
    fn resolve_images(&mut self, scene: &mut OverlayScene, scale: f32, width: i32, height: i32) {
        scene.images.retain_mut(|image| {
            if let Some(decoded) = self
                .decoded
                .iter()
                .find(|decoded| decoded.source == image.source)
            {
                image.pixels = Some(Arc::clone(&decoded.pixels));
                return true;
            }
            if !self.requested.iter().any(|path| path == &image.source) {
                let wanted = decode_size(
                    (image.bounds.width, image.bounds.height),
                    scale,
                    (width, height),
                );
                let submitted = self.images.as_ref().is_some_and(|images| {
                    images.submit(WallpaperRequest {
                        path: image.source.clone(),
                        outputs: vec![wanted],
                    })
                });
                if submitted {
                    self.requested.push(image.source.clone());
                }
            }
            false
        });
    }

    /// Asks the decoder for the waiting portrait, once, at the size this screen draws it.
    ///
    /// Asked for here rather than when the reading arrives because the size is a screen's. A
    /// path already asked for — the wallpaper, if somebody made the two the same — is not asked
    /// again: its answer settles the portrait when it arrives, as any answer for that path does.
    fn request_portrait(&mut self, bounds: (f32, f32), scale: f32, width: i32, height: i32) {
        let Some(portrait) = &self.portrait else {
            return;
        };
        if self.requested.iter().any(|path| path == portrait) {
            return;
        }
        let submitted = self.images.as_ref().is_some_and(|images| {
            images.submit(WallpaperRequest {
                path: portrait.clone(),
                outputs: vec![decode_size(bounds, scale, (width, height))],
            })
        });
        if submitted {
            self.requested.push(portrait.clone());
        }
    }

    /// # Safety
    /// This output's surface must be live.
    unsafe fn try_render(&mut self, index: usize) {
        if !self.running || !self.outputs[index].can_render() {
            return;
        }
        let (width, height) = (self.outputs[index].width, self.outputs[index].height);
        let surface = self.outputs[index].surface;
        if self.outputs[index].renderer.is_none() {
            // SAFETY: the display and the surface are live until this session's teardown.
            match unsafe { Renderer::new(&mut self.egl, self.display) } {
                Ok(renderer) => self.outputs[index].renderer = Some(renderer),
                Err(error) => {
                    self.stop_drawing(index, &format!("EGL initialization failed: {error}"));
                    return;
                }
            }
        }
        let scale = self.outputs[index].scale;
        let (Some(physical_width), Some(physical_height)) =
            (scale.physical_size(width), scale.physical_size(height))
        else {
            self.stop_drawing(
                index,
                "the buffer size overflows while applying the surface scale",
            );
            return;
        };
        // Exactly one callback outstanding per surface, requested before the buffer is submitted.
        // SAFETY: the surface is live.
        let callback = unsafe { surface_frame(surface) };
        if callback.is_null() {
            self.stop_drawing(index, "unable to request a Wayland frame callback");
            return;
        }
        let data = (self as *mut Self).cast();
        // SAFETY: the callback is live and the listener outlives this session.
        if unsafe { add_listener(callback.cast(), &self.frame_listener, data) }.is_err() {
            // SAFETY: the callback was created immediately above.
            unsafe { proxy_destroy(callback.cast()) };
            self.stop_drawing(index, "unable to register the Wayland frame listener");
            return;
        }
        let now = self.input.now();
        self.outputs[index].frame_submitted(callback, now);

        let layout = Layout::for_surface(width, height);
        let mut composed = scene_in(&self.model, &layout, &self.theme, self.language);
        self.resolve_images(
            &mut composed,
            scale.factor(),
            physical_width,
            physical_height,
        );
        self.request_portrait(
            (layout.avatar.width, layout.avatar.height),
            scale.factor(),
            physical_width,
            physical_height,
        );
        // SAFETY: the renderer owns EGL state for this still-live surface.
        let result = unsafe { self.render_scene(index, composed, physical_width, physical_height) };
        match result {
            Ok(()) => {
                self.outputs[index].pacing.mark_render_succeeded();
                self.painted = true;
            }
            Err(error) => self.stop_drawing(index, &error),
        }
    }

    /// Takes one output out of the drawing set after a frame failed on it, and keeps the session.
    ///
    /// Its renderer goes, because whatever EGL state it held is the state that just failed and a
    /// later frame is better off building it again. Its lock surface stays: the protocol wants
    /// exactly one for every output until the lock ends, and destroying this one would trade a
    /// screen this shell cannot draw on for a protocol obligation it no longer meets. The frame
    /// callback goes too, because the render that failed never committed the buffer that would
    /// have earned an answer to it.
    fn stop_drawing(&mut self, index: usize, reason: &str) {
        let output = &mut self.outputs[index];
        if !output.drawable {
            return;
        }
        let frame = output.stop_drawing();
        // SAFETY: the callback was this output's own and nothing else refers to it now.
        unsafe { proxy_destroy(frame.cast()) };
        let drawable_left = self.outputs.iter().filter(|output| output.drawable).count();
        let ending = match after_failure(drawable_left) {
            AfterFailure::KeepDrawing => "the prompt stays up on the other screens",
            AfterFailure::NothingLeftToDrawOn => {
                "no screen is left to draw the prompt on; the session stays locked"
            }
        };
        log::line(
            log::Level::State,
            "lock",
            &format!("this screen can no longer be drawn on: {reason}; {ending}"),
        );
    }

    /// # Safety
    /// This output's surface and renderer must be live.
    unsafe fn render_scene(
        &mut self,
        index: usize,
        composed: OverlayScene,
        physical_width: i32,
        physical_height: i32,
    ) -> Result<(), String> {
        let scale = self.outputs[index].scale.factor();
        let shapes: Vec<_> = composed
            .shapes
            .iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let overlays: Vec<_> = composed
            .overlays
            .iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let images = physical_images(&composed.images, scale);
        let clipped_text = physical_text(&composed.clipped_text, scale);
        let surface = self.outputs[index].surface;
        let renderer = self.outputs[index]
            .renderer
            .as_mut()
            .ok_or("the renderer could not be initialized")?;
        // SAFETY: the renderer owns EGL state for this live surface, and every slice above
        // outlives the call.
        unsafe {
            renderer.render(
                surface,
                physical_width,
                physical_height,
                RenderScene {
                    shapes: &shapes,
                    text: &[],
                    icon_glyphs: &[],
                    confined_text: &[],
                    icons: &[],
                    images: &images,
                    overlays: &overlays,
                    overlay_icons: &[],
                    editor_clip: None,
                    underlays: &[],
                    clipped_text: &clipped_text,
                    scissored_text: &[],
                    editor_overlays: &[],
                },
            )
        }
    }

    /// # Safety
    /// The display must be live for the whole loop.
    unsafe fn event_loop(&mut self) {
        while self.running {
            // Three clocks, and the loop sleeps no further than the nearest: key repeat, the
            // turn of the minute, and a frame callback running out of credit.
            //
            // What is compared here is how long each has left, never when each falls due. Two of
            // the three are instants on this session's elapsed-time clock and the third is a
            // second on the wall, and those are not the same quantity: taking the smallest of
            // them directly would be reading a wall-clock second as an elapsed one. Subtracting
            // first leaves three plain durations, each worked out against the clock it belongs
            // to — and the minute's is derived from the wall every turn, so a suspend or a
            // corrected system clock cannot leave it holding a stale one.
            let now = self.input.now();
            let minute = clock::until_next_minute(clock::now());
            let wait = [
                self.input.next_deadline().map(|at| at.saturating_sub(now)),
                self.next_frame_deadline().map(|at| at.saturating_sub(now)),
                Some(minute),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(minute);
            let Some(pump) = &self.pump else {
                self.fail("the session timer is unavailable");
                break;
            };
            if let Err(error) = pump.arm_after(wait) {
                self.fail(error);
                continue;
            }
            // A checker that has gone leaves its end of the pipe readable for ever, so watching
            // it after that would return from every poll immediately and spin this loop at full
            // speed behind a lock screen nobody can open. Once it is gone there is nothing left
            // to hear from it.
            let mut sources = Vec::with_capacity(2);
            let authenticator_index = (!self.authenticator.exited()).then(|| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd: self.authenticator.fd(),
                    events: crate::platform::timer::POLLIN,
                });
                index
            });
            let images_index = self.images.as_ref().map(|images| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd: images.fd(),
                    events: crate::platform::timer::POLLIN,
                });
                index
            });
            // SAFETY: the display is live and this is the only reader of it.
            let ready = match unsafe { pump.wait(self.display, &sources) } {
                Ok(ready) => ready,
                Err(error) => {
                    self.fail(error);
                    break;
                }
            };
            if let Some(index) = authenticator_index {
                self.drain_authenticator(ready.sources[index]);
            }
            if let Some(index) = images_index
                && ready.sources[index] & crate::platform::timer::POLLIN != 0
            {
                self.drain_images();
            }
            if ready.timer {
                for event in self.input.on_timer() {
                    self.handle_input(event);
                }
                if clock::minute_due(clock::now(), self.next_minute) {
                    self.tick_clock();
                }
                // SAFETY: every surface reached here is live for as long as its output is.
                unsafe { self.recover_lost_frames() };
            }
            self.decorate_once();
        }
    }

    /// Reads the account's name and portrait, once, after the screen is covered and painted.
    ///
    /// This is a synchronous round trip to another service, and doing it here rather than before
    /// the lock is the difference between a slow accounts service costing a redraw and it holding
    /// the desktop in full view until it answers.
    fn decorate_once(&mut self) {
        if !may_decorate(self.locked, self.painted, self.decorated) {
            return;
        }
        self.decorated = true;
        let identity = (self.decorate)();
        // The portrait waits for its decoder, and is asked for by the redraw below. One already
        // decoded, as the wallpaper would be if the two were the same file, is the model's now.
        self.portrait = identity.avatar;
        let decoded = self.portrait.as_ref().is_some_and(|portrait| {
            self.decoded
                .iter()
                .any(|decoded| &decoded.source == portrait)
        });
        let portrait = if decoded { self.portrait.take() } else { None };
        let named = self.model.decorate(identity.name, portrait);
        if named || self.portrait.is_some() {
            self.redraw_everything();
        }
    }

    /// Lets the lock go the way the protocol allows from where it is, and makes sure the request
    /// reaches the compositor before this process stops existing.
    ///
    /// Which request is valid is decided by `locked` alone — `destroy` before it, and after it
    /// `destroy` is `invalid_destroy`. Which request is *right* is decided by why this is ending.
    /// A session this shell is walking away from for its own reasons — a renderer that failed, a
    /// connection that dropped — is not one to unlock: the protocol keeps a session locked when
    /// its lock client dies, so sending nothing and ending is what leaves the screen covered.
    /// That is the whole reason a locker is safe to write as an ordinary client, and it is worth
    /// more here than a tidy teardown.
    unsafe fn finish(&mut self) {
        for index in 0..self.outputs.len() {
            // SAFETY: every proxy below belongs to this session and is destroyed once.
            unsafe { self.destroy_output_surface(index) };
        }
        if !self.lock.is_null() {
            let lock = std::mem::replace(&mut self.lock, ptr::null_mut());
            match let_go(self.locked, self.ending, self.finished) {
                // SAFETY: `let_go` answers `Unlock` only after `locked`, which is the protocol's
                // own condition for this request.
                LetGo::Unlock => unsafe { session_lock_unlock_and_destroy(lock) },
                // SAFETY: `let_go` answers `Destroy` only before `locked`, likewise.
                LetGo::Destroy => unsafe { session_lock_destroy(lock) },
                LetGo::Nothing => {}
            }
        }
        if self.lock_manager.is_bound() {
            // The protocol says destroying the manager has no effect on a lock already taken, so
            // this is only tidiness — and it is done after the lock itself, never before.
            let manager = self.lock_manager.release();
            // SAFETY: the manager was bound by this session and nothing else refers to it.
            unsafe { session_lock_manager_destroy(manager) };
        }
        if !self.display.is_null() {
            // A request still sitting in the outgoing buffer dies with the socket, and the one
            // request that must not die there is the one that unlocks the session.
            // SAFETY: the display is live until this function returns.
            unsafe {
                wl_display_flush(self.display);
                wl_display_roundtrip(self.display);
            }
        }
    }

    /// # Safety
    /// Every proxy this output holds must be live and unreferenced elsewhere.
    unsafe fn destroy_output_surface(&mut self, index: usize) {
        let output = &mut self.outputs[index];
        let (frame, scale, viewport, lock_surface, surface) = (
            std::mem::replace(&mut output.frame_callback, ptr::null_mut()),
            std::mem::replace(&mut output.fractional_scale, ptr::null_mut()),
            std::mem::replace(&mut output.viewport, ptr::null_mut()),
            std::mem::replace(&mut output.lock_surface, ptr::null_mut()),
            std::mem::replace(&mut output.surface, ptr::null_mut()),
        );
        // The renderer's EGL surface refers to the Wayland surface, so it goes first.
        output.renderer = None;
        // Nothing is outstanding once the callback is destroyed, so nothing is owed a recovery.
        output.frame_since = None;
        // SAFETY: each proxy was this output's own and is now unreachable from it.
        unsafe {
            proxy_destroy(frame.cast());
            proxy_destroy(scale.cast());
            proxy_destroy(viewport.cast());
            session_lock_surface_destroy(lock_surface);
            proxy_destroy(surface.cast());
        }
    }

    /// Gives up fractional scaling on every output and falls back to whole-number scale.
    ///
    /// One of the pair being taken away is enough: the two are only ever used together, and a
    /// viewport without the scale that sizes it would leave every surface at the last
    /// destination it was told.
    fn release_fractional_scaling(&mut self) {
        for index in 0..self.outputs.len() {
            let output = &mut self.outputs[index];
            let scale = std::mem::replace(&mut output.fractional_scale, ptr::null_mut());
            let viewport = std::mem::replace(&mut output.viewport, ptr::null_mut());
            // SAFETY: both belonged to this output and nothing else refers to them.
            unsafe {
                proxy_destroy(scale.cast());
                proxy_destroy(viewport.cast());
            }
            // SAFETY: the surface, when there is one, is live.
            unsafe { self.apply_buffer_scale(index) };
        }
    }

    fn output_index(&self, proxy: *mut wl_output) -> Option<usize> {
        self.outputs.iter().position(|output| output.proxy == proxy)
    }

    fn lock_surface_index(&self, proxy: *mut ext_session_lock_surface_v1) -> Option<usize> {
        self.outputs
            .iter()
            .position(|output| output.lock_surface == proxy)
    }
}

impl Drop for LockSession {
    fn drop(&mut self) {
        // Bounded: a decode stuck reading a picture on a stalled mount is let go rather than
        // waited for, because by now the unlock is sent and the resident is waiting on this exit.
        if let Some(images) = &mut self.images {
            images.shutdown();
        }
        // Also covers early startup errors which never reached finish(). Never unlock here:
        // disconnect without unlock_and_destroy preserves the compositor's fail-closed lock.
        for index in 0..self.outputs.len() {
            // SAFETY: the session still owns these proxies; normal finish has nulled its children.
            unsafe { self.destroy_output_surface(index) };
        }
        self.egl.shutdown();
        if !self.display.is_null() {
            // SAFETY: no callback dispatch occurs during teardown. Local proxy destruction sends
            // no unlock request; normal finish already nulled the lock and manager when released.
            unsafe {
                proxy_destroy(self.lock.cast());
                proxy_destroy(self.keyboard.cast());
                for output in &self.outputs {
                    proxy_destroy(output.proxy.cast());
                }
                proxy_destroy(self.lock_manager.release_raw());
                proxy_destroy(self.fractional_scale_manager.release_raw());
                proxy_destroy(self.viewporter.release_raw());
                proxy_destroy(self.seat.release_raw());
                proxy_destroy(self.compositor.release_raw());
                proxy_destroy(self.registry.cast());
                // No renderer or EGL thread state can reference the native connection now.
                wl_display_disconnect(self.display);
            }
            self.display = ptr::null_mut();
        }
    }
}

/// Reads `data` back as the session that registered the callback.
///
/// # Safety
/// `data` must be the pointer a listener was registered with, and the session must still be
/// alive — which it is for the whole of `run`, where every listener is attached.
unsafe fn session_from(data: *mut c_void) -> Option<&'static mut LockSession> {
    if data.is_null() {
        return None;
    }
    // SAFETY: the caller's contract is exactly this cast's requirement.
    Some(unsafe { &mut *data.cast::<LockSession>() })
}

unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    if interface.is_null() {
        session.fail("the Wayland registry sent a null interface name");
        return;
    }
    // SAFETY: Wayland owns this NUL-terminated string for the callback's duration.
    let interface = unsafe { CStr::from_ptr(interface) }.to_bytes();
    // SAFETY: the registry is live and every bind below names its own interface.
    unsafe {
        if interface == b"wl_compositor" && !session.compositor.is_bound() {
            session.compositor.bind(
                registry_bind(
                    registry,
                    name,
                    c"wl_compositor".as_ptr(),
                    version.min(4),
                    &raw const wl_compositor_interface,
                )
                .cast(),
                name,
            );
        } else if interface == b"ext_session_lock_manager_v1" && !session.lock_manager.is_bound() {
            session
                .lock_manager
                .bind(session_lock_manager_bind(registry, name), name);
        } else if interface == b"wl_seat" && !session.seat.is_bound() {
            session.seat.bind(
                registry_bind(
                    registry,
                    name,
                    c"wl_seat".as_ptr(),
                    version.min(5),
                    &raw const wl_seat_interface,
                )
                .cast(),
                name,
            );
            if !session.seat.is_bound()
                || add_listener(session.seat.proxy().cast(), &session.seat_listener, data).is_err()
            {
                session.degrade("this seat sent no keyboard; the prompt waits for one that does");
            }
        } else if interface == b"wl_output" {
            let output: *mut wl_output = registry_bind(
                registry,
                name,
                c"wl_output".as_ptr(),
                version.min(4),
                &raw const wl_output_interface,
            )
            .cast();
            if output.is_null()
                || add_listener(output.cast(), &session.output_listener, data).is_err()
            {
                proxy_destroy(output.cast());
                session.degrade("this output could not be listened to and is left undrawn");
            } else {
                session.outputs.push(LockOutput::new(name, output));
            }
        } else if interface == b"wp_viewporter" && !session.viewporter.is_bound() {
            session.viewporter.bind(
                registry_bind(
                    registry,
                    name,
                    c"wp_viewporter".as_ptr(),
                    version.min(1),
                    &raw const WP_VIEWPORTER_INTERFACE,
                )
                .cast(),
                name,
            );
        } else if interface == b"wp_fractional_scale_manager_v1"
            && !session.fractional_scale_manager.is_bound()
        {
            session.fractional_scale_manager.bind(
                registry_bind(
                    registry,
                    name,
                    c"wp_fractional_scale_manager_v1".as_ptr(),
                    version.min(1),
                    &raw const WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                )
                .cast(),
                name,
            );
        }
    }
}

unsafe extern "C" fn registry_remove(data: *mut c_void, _: *mut wl_registry, name: u32) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    if let Some(index) = session
        .outputs
        .iter()
        .position(|output| output.name == name)
    {
        // The output is gone, so its surface goes with it. The protocol only warns against
        // destroying a lock surface whose output is still there — that is the case that leaves
        // a live screen with the compositor's own colour on it.
        // SAFETY: the proxies belong to this output and nothing else refers to them.
        unsafe { session.destroy_output_surface(index) };
        let output = session.outputs.remove(index);
        // SAFETY: the output proxy was this session's own.
        unsafe { proxy_destroy(output.proxy.cast()) };
        return;
    }
    // Everything else this session bound. None of it ends the lock, because none of it is what
    // holds the screen: these are factories, and Wayland does not take a factory's products away
    // with it. `ext_session_lock_manager_v1.destroy` says so outright — "Existing objects created
    // through this interface remain valid" — and the same is true of the surfaces `wl_compositor`
    // made. What is lost is the ability to make more, which costs an output arriving later and
    // nothing that is already on screen. Ending here would cost every screen its prompt while
    // the compositor kept the session covered.
    // SAFETY: each proxy was bound by this session, and `release` hands it over exactly once.
    unsafe {
        if session.compositor.is(name) {
            proxy_destroy(session.compositor.release_raw());
            session.degrade("wl_compositor was removed; no further output can be dressed");
        } else if session.lock_manager.is(name) {
            proxy_destroy(session.lock_manager.release_raw());
            session.degrade("the session-lock manager was removed; the lock it made stands");
        } else if session.seat.is(name) {
            session.input.release_keyboard();
            proxy_destroy(session.keyboard.cast());
            session.keyboard = ptr::null_mut();
            proxy_destroy(session.seat.release_raw());
            session.degrade("wl_seat was removed; the prompt stays up until a seat returns");
        } else if session.viewporter.is(name) {
            session.release_fractional_scaling();
            proxy_destroy(session.viewporter.release_raw());
        } else if session.fractional_scale_manager.is(name) {
            session.release_fractional_scaling();
            proxy_destroy(session.fractional_scale_manager.release_raw());
        }
    }
}

unsafe extern "C" fn output_geometry(
    _: *mut c_void,
    _: *mut wl_output,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: *const c_char,
    _: *const c_char,
    _: i32,
) {
}

unsafe extern "C" fn output_mode(
    _: *mut c_void,
    _: *mut wl_output,
    _: u32,
    _: i32,
    _: i32,
    _: i32,
) {
}

unsafe extern "C" fn output_done(data: *mut c_void, output: *mut wl_output) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let Some(index) = session.output_index(output) else {
        return;
    };
    session.outputs[index].described = true;
    // An output that arrives while the lock is already held gets its surface here, which is the
    // same path the first ones took.
    // SAFETY: the compositor and lock proxies are live for the session's whole life.
    unsafe { session.create_missing_surfaces(data) };
}

unsafe extern "C" fn output_scale(data: *mut c_void, output: *mut wl_output, scale: i32) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let Some(index) = session.output_index(output) else {
        return;
    };
    session.outputs[index].integer_scale = scale.max(1);
    // SAFETY: the surface, when there is one, is live.
    unsafe { session.apply_buffer_scale(index) };
}

unsafe extern "C" fn output_name(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}

unsafe extern "C" fn seat_capabilities(data: *mut c_void, seat: *mut wl_seat, capabilities: u32) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    // SAFETY: the seat is live and the keyboard is created or released once per transition.
    unsafe {
        if capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0 && session.keyboard.is_null() {
            session.keyboard = seat_get_keyboard(seat);
            if session.keyboard.is_null()
                || session.input.acquire_keyboard().is_err()
                || add_listener(session.keyboard.cast(), &session.keyboard_listener, data).is_err()
            {
                session.input.release_keyboard();
                proxy_destroy(session.keyboard.cast());
                session.keyboard = ptr::null_mut();
                session.degrade("this keyboard could not be taken; the prompt waits for another");
            }
        } else if capabilities & WL_SEAT_CAPABILITY_KEYBOARD == 0 && !session.keyboard.is_null() {
            session.input.release_keyboard();
            proxy_destroy(session.keyboard.cast());
            session.keyboard = ptr::null_mut();
        }
    }
}

unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}

unsafe extern "C" fn keyboard_keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    match unsafe { session_from(data) } {
        Some(session) => {
            if let Err(error) = session.input.install_keymap(format, fd, size) {
                // The keymap already installed, if there is one, keeps translating keys; a lock
                // that ended here would take the prompt away over a layout it did not like.
                session.degrade(&format!("this keymap was refused: {error}"));
            } else {
                // The layout's name only exists once a keymap has arrived.
                session.sync_keyboard_readings();
            }
        }
        // The descriptor is transferred by the protocol and is this process's to close either way.
        None => crate::platform::xkb::Keyboard::close_keymap_fd(fd),
    }
}

unsafe extern "C" fn keyboard_enter(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    _: *mut wl_surface,
    _: *mut c_void,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    // Every lock surface is this session's, and the compositor routes keys to lock surfaces
    // alone, so whichever one the focus landed on is one of ours.
    session.input.keyboard_enter(true, serial);
    session.sync_keyboard_readings();
}

unsafe extern "C" fn keyboard_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
) {
    // SAFETY: `data` is the session this listener was registered with.
    if let Some(session) = unsafe { session_from(data) } {
        session.input.keyboard_leave();
    }
}

unsafe extern "C" fn keyboard_key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let pressed = state == WL_KEYBOARD_KEY_STATE_PRESSED;
    if let Some(event) = session.input.keyboard_key(serial, key, pressed) {
        session.handle_input(event);
        return;
    }
    // A press that produced nothing is ordinary when the key simply has no meaning here — a
    // media key, a function key nobody bound. It is a fault when there is no keymap to read it
    // with, and that fault looks exactly like a screen that ignores the password: the clock goes
    // on turning while every keystroke falls through. Nothing about the key itself is said,
    // because this is a password field.
    if pressed && !session.input.can_read_keys() {
        session.log.error(
            "lock.input",
            "a key arrived with no keymap to read it; the field cannot be typed into",
        );
    }
}

unsafe extern "C" fn keyboard_modifiers(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    session
        .input
        .keyboard_modifiers(depressed, latched, locked, group);
    // Caps Lock and the layout both live in the modifier state, and this is the event that
    // carries a change to either.
    session.sync_keyboard_readings();
}

unsafe extern "C" fn keyboard_repeat_info(
    data: *mut c_void,
    _: *mut wl_keyboard,
    rate: i32,
    delay: i32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    if let Some(session) = unsafe { session_from(data) } {
        session.input.keyboard_repeat_info(rate, delay);
    }
}

unsafe extern "C" fn lock_locked(data: *mut c_void, _: *mut ext_session_lock_v1) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    session.locked = true;
    // Here and nowhere else. `locked` is the compositor's promise that a locked frame has been
    // presented on every output, which is exactly the fact whoever is holding sleep off is
    // waiting for — anything earlier would be this shell's own optimism.
    if let Some(ready) = session.ready.as_mut() {
        ready.announce();
    }
    session.apply(Event::Locked);
}

unsafe extern "C" fn lock_finished(data: *mut c_void, _: *mut ext_session_lock_v1) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    // The compositor refused the lock or took it away. Either way this process is done, and it
    // must not pretend it unlocked anything.
    session.finished = true;
    let covered = session.locked;
    session.apply(Event::Finished);
    session.ending = finished_means(covered, session.expected_another);
    if session.ending == Ending::Declined {
        return;
    }
    if session.failure.is_none() {
        session.failure = Some(if covered {
            "the compositor ended the session lock".into()
        } else {
            "the compositor refused the session lock".to_owned()
        });
    }
}

unsafe extern "C" fn lock_surface_configure(
    data: *mut c_void,
    surface: *mut ext_session_lock_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let Some(index) = session.lock_surface_index(surface) else {
        return;
    };
    let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
        session.stop_drawing(
            index,
            "the compositor configured a lock surface larger than this shell can draw",
        );
        return;
    };
    session.outputs[index].width = width;
    session.outputs[index].height = height;
    // A configure is the compositor saying this output is worth drawing on, which is reason
    // enough to try one that a failed frame took out of the set.
    session.outputs[index].drawable = true;
    // Acknowledged before anything is drawn, and always the serial being answered.
    // SAFETY: the lock surface is live and owned by this session.
    unsafe { session_lock_surface_ack_configure(surface, serial) };
    session.outputs[index].attach.acknowledge_configure();
    session.outputs[index].compositor_spoke();
    // SAFETY: the surface is live and this only sets the scale and draws.
    unsafe {
        session.apply_buffer_scale(index);
        session.try_render(index);
    }
}

unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let index = session
        .outputs
        .iter()
        .position(|output| output.frame_callback == callback);
    // SAFETY: the callback is this session's own and fires once.
    unsafe { proxy_destroy(callback.cast()) };
    let Some(index) = index else {
        return;
    };
    session.outputs[index].frame_answered();
    // SAFETY: the surface is live.
    unsafe { session.try_render(index) };
}

unsafe extern "C" fn fractional_preferred_scale(
    data: *mut c_void,
    scale: *mut wp_fractional_scale_v1,
    numerator: u32,
) {
    // SAFETY: `data` is the session this listener was registered with.
    let Some(session) = (unsafe { session_from(data) }) else {
        return;
    };
    let Some(index) = session
        .outputs
        .iter()
        .position(|output| output.fractional_scale == scale)
    else {
        return;
    };
    session.outputs[index].preferred_fractional_scale = numerator.max(1);
    // SAFETY: the surface is live.
    unsafe { session.apply_buffer_scale(index) };
}

/// What to call the person whose session this is, when nothing else can say.
pub(super) fn fallback_user_name() -> String {
    std::env::var("USER")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "user".to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::Identity;
    use super::{
        AfterFailure, Authenticator, Ending, FRAME_DEADLINE, Layout, LetGo, LockOutput,
        LockSession, Lockscreen, MAX_STALL_SHIFT, Theme, WallpaperRequest, WallpaperWorker,
        after_failure, decode_size, fallback_user_name, finished_means, frame_recovery_due, let_go,
        may_decorate, scene, settle_portrait, stall_wait,
    };
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_session_without_a_name_still_has_something_to_greet() {
        assert!(!fallback_user_name().is_empty());
    }

    /// A directory of one test's own, removed with everything in it however the test ends.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A directory of one test's own, under its resolved name so no component is a link.
    fn scratch(name: &str) -> (Scratch, PathBuf) {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "rhyven-lock-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let base = std::fs::canonicalize(&scratch.0).unwrap();
        (scratch, base)
    }

    /// A one-pixel BMP whose pixels begin `offset` bytes in, written sparse so the gap the format
    /// allows between its headers and its pixels costs no disk.
    fn distant_bmp(path: &Path, offset: u32) {
        use std::os::unix::fs::FileExt;
        let mut header = [0_u8; 54];
        header[0..2].copy_from_slice(b"BM");
        header[2..6].copy_from_slice(&(offset + 4).to_le_bytes());
        header[10..14].copy_from_slice(&offset.to_le_bytes());
        header[14..18].copy_from_slice(&40_u32.to_le_bytes());
        header[18..22].copy_from_slice(&1_i32.to_le_bytes());
        header[22..26].copy_from_slice(&1_i32.to_le_bytes());
        header[26..28].copy_from_slice(&1_u16.to_le_bytes());
        header[28..30].copy_from_slice(&24_u16.to_le_bytes());
        let file = std::fs::File::create(path).unwrap();
        file.write_all_at(&header, 0).unwrap();
        file.write_all_at(&[0x30, 0x20, 0x10, 0], u64::from(offset))
            .unwrap();
    }

    /// Waits on the portrait as the session does, asks the real decoder for it as the session
    /// does, and settles the wait with its answer: what the model would be handed.
    fn portrait_after_its_decode(path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
        let mut waiting = Some(path.to_path_buf());
        let mut worker = WallpaperWorker::new().unwrap();
        assert!(worker.submit(WallpaperRequest {
            path: path.to_path_buf(),
            outputs: vec![decode_size((96.0, 96.0), 1.0, (1920, 1080))],
        }));
        let due = Instant::now() + Duration::from_secs(10);
        let result = loop {
            if let Some(result) = worker.drain().pop() {
                break result;
            }
            assert!(Instant::now() < due, "the decoder never answered");
            std::thread::sleep(Duration::from_millis(5));
        };
        worker.shutdown();
        let handed = settle_portrait(&mut waiting, &result.path, result.pixels.is_ok());
        (handed, waiting)
    }

    /// The portrait is read by the wallpaper worker, under the wallpaper's limit, and is the
    /// model's once that reader has decoded it. Held to an icon's 8 MiB up front, a picture that
    /// reader opens was dropped before it was ever asked for.
    #[test]
    fn a_portrait_past_the_icon_limit_is_handed_to_the_model() {
        let (_scratch, base) = scratch("large-portrait");
        let path = base.join("face.bmp");
        distant_bmp(&path, 9 * 1024 * 1024);

        assert_eq!(portrait_after_its_decode(&path), (Some(path), None));
    }

    /// A portrait its reader refuses ends the wait with nothing, so the model keeps the
    /// placeholder rather than a ring around a picture that never arrives.
    #[test]
    fn a_portrait_its_reader_refuses_leaves_the_placeholder() {
        let (_scratch, base) = scratch("refused-portrait");
        let real = base.join("real");
        std::fs::create_dir(&real).unwrap();
        distant_bmp(&real.join("face.bmp"), 54);
        std::os::unix::fs::symlink(&real, base.join("link")).unwrap();
        std::os::unix::fs::symlink(real.join("face.bmp"), base.join("face.bmp")).unwrap();
        let past = base.join("past.bmp");
        std::fs::File::create(&past)
            .unwrap()
            .set_len(crate::platform::icon::InputLimit::Wallpaper.bytes() + 1)
            .unwrap();

        let face = real.join("face.bmp");
        assert_eq!(portrait_after_its_decode(&face), (Some(face), None));
        for refused in [
            base.join("link/face.bmp"),
            base.join("face.bmp"),
            real.clone(),
            past,
            base.join("gone.bmp"),
        ] {
            assert_eq!(
                portrait_after_its_decode(&refused),
                (None, None),
                "{refused:?}"
            );
        }
    }

    /// The decoder answers for the wallpaper too, and an answer for another picture is not the
    /// portrait's, whichever way it went.
    #[test]
    fn a_decode_of_another_picture_leaves_the_portrait_waiting() {
        let portrait = PathBuf::from("/var/lib/AccountsService/icons/ada");
        let mut waiting = Some(portrait.clone());
        let wallpaper = Path::new("/home/ada/wallpapers/eyes.png");

        assert_eq!(settle_portrait(&mut waiting, wallpaper, true), None);
        assert_eq!(settle_portrait(&mut waiting, wallpaper, false), None);
        assert_eq!(waiting, Some(portrait));

        let mut nothing = None;
        assert_eq!(settle_portrait(&mut nothing, wallpaper, true), None);
    }

    /// The suspend recovery, as a decision: a callback answered inside the deadline is never
    /// disturbed, and one that outlives it is given up on so the screen can be drawn again.
    #[test]
    fn a_frame_callback_is_given_up_on_only_once_it_has_outlived_its_deadline() {
        let submitted = Duration::from_secs(10);

        // Nothing outstanding is nothing to give up on, however long the session has run.
        assert!(!frame_recovery_due(
            None,
            0,
            submitted + FRAME_DEADLINE * 100
        ));
        // A frame being drawn right now, and one answered just inside the deadline.
        assert!(!frame_recovery_due(Some(submitted), 0, submitted));
        assert!(!frame_recovery_due(
            Some(submitted),
            0,
            submitted + FRAME_DEADLINE - Duration::from_millis(1)
        ));
        // And the one the machine slept through. This is also the case seen a second into a
        // fresh lock, where the very first frame of all went unanswered.
        assert!(frame_recovery_due(
            Some(submitted),
            0,
            submitted + FRAME_DEADLINE
        ));
        assert!(frame_recovery_due(
            Some(submitted),
            0,
            submitted + FRAME_DEADLINE * 60
        ));
    }

    /// Each silence waits longer than the one before it.
    ///
    /// A screen coming back from a suspend answers nothing for several seconds, so the attempt
    /// that follows the first has to be soon; a screen blanked for the night answers nothing at
    /// all, so they cannot stay soon.
    #[test]
    fn each_silence_waits_longer_than_the_one_before_it() {
        let submitted = Duration::from_secs(10);

        for attempts in 0..MAX_STALL_SHIFT {
            let wait = stall_wait(attempts);
            assert_eq!(wait, stall_wait(attempts + 1) / 2, "{attempts}");
            // The moment before its own wait is up, and the moment it is.
            assert!(!frame_recovery_due(
                Some(submitted),
                attempts,
                submitted + wait - Duration::from_millis(1)
            ));
            assert!(frame_recovery_due(
                Some(submitted),
                attempts,
                submitted + wait
            ));
        }
        // And the doubling stops rather than running off the end of a `Duration`.
        assert_eq!(
            stall_wait(MAX_STALL_SHIFT),
            stall_wait(MAX_STALL_SHIFT + 1_000)
        );
    }

    /// The property the doubling exists to protect: a screen nothing is pacing costs a dozen
    /// draws in a night, not one a second.
    ///
    /// Counted the way the loop actually runs it — give up, ask for another frame at that same
    /// moment, wait the next silence out — rather than asserted as a formula, so the arithmetic
    /// being described is the arithmetic being run.
    #[test]
    fn a_screen_dark_all_night_is_drawn_a_dozen_times() {
        const NIGHT: Duration = Duration::from_secs(8 * 60 * 60);

        let mut now = Duration::ZERO;
        let mut submitted = Duration::ZERO;
        let mut attempts = 0;
        while now < NIGHT {
            now = submitted + stall_wait(attempts);
            if now >= NIGHT {
                break;
            }
            assert!(frame_recovery_due(Some(submitted), attempts, now));
            // What the recovery does: gives up, and the render that follows asks for a new frame.
            attempts += 1;
            submitted = now;
        }

        assert_eq!(attempts, 14, "draws in eight hours of silence");
        // For scale: a fixed one-second retry would have drawn this many.
        assert_eq!(NIGHT.as_secs() / FRAME_DEADLINE.as_secs(), 28_800);
    }

    /// Before `locked`, `unlock_and_destroy` is `invalid_unlock` and nothing was covered anyway.
    #[test]
    fn a_lock_that_never_took_is_only_destroyed() {
        for ending in [Ending::Unlocked, Ending::Failed] {
            for finished in [false, true] {
                assert_eq!(let_go(false, ending, finished), LetGo::Destroy);
            }
        }
    }

    #[test]
    fn the_password_is_the_one_thing_that_opens_a_session() {
        assert_eq!(let_go(true, Ending::Unlocked, false), LetGo::Unlock);
    }

    /// The compositor's own decision that the lock is over, which it asks to be answered with
    /// this request whether or not a password was ever accepted.
    #[test]
    fn a_compositor_that_finished_the_lock_is_answered_as_it_asked() {
        assert_eq!(let_go(true, Ending::Failed, true), LetGo::Unlock);
    }

    /// The case the whole shape exists for: a lock that is up, and a shell giving up for its own
    /// reasons. Sending nothing leaves the compositor holding a locked session, which is what
    /// the protocol promises for a lock client that goes away.
    #[test]
    fn only_a_refusal_the_guard_predicted_is_an_ordinary_end() {
        // The protocol does not say why it refused, so what this process knew beforehand is the
        // only honest reading. A guard held by somebody else predicts the one refusal that means
        // "there is already a lock here"; every other refusal leaves the screen uncovered, and
        // reporting one of those as success is how a suspend proceeds over a desktop on show.
        assert_eq!(finished_means(false, true), Ending::Declined);
        assert_eq!(finished_means(false, false), Ending::Failed);
    }

    #[test]
    fn a_live_lock_taken_away_leaves_the_session_open_and_says_so() {
        // Whatever the guard said: something was covered and the compositor ended it. This side
        // answers `unlock_and_destroy` and the session is open, which is what the resident has
        // to hear — read as a failure, it kept `LockedHint` at true over a desktop in plain view.
        assert_eq!(finished_means(true, true), Ending::Revoked);
        assert_eq!(finished_means(true, false), Ending::Revoked);
        assert_eq!(let_go(true, Ending::Revoked, true), LetGo::Unlock);
    }

    #[test]
    fn a_failure_under_a_live_lock_sends_nothing_and_leaves_the_screen_covered() {
        assert_eq!(let_go(true, Ending::Failed, false), LetGo::Nothing);
    }

    #[test]
    fn a_screen_that_cannot_be_drawn_on_costs_that_screen_and_never_the_lock() {
        // One head of two fails: the prompt is still in front of the user on the other.
        assert_eq!(after_failure(1), AfterFailure::KeepDrawing);
        assert_eq!(after_failure(7), AfterFailure::KeepDrawing);
        // The last one fails. Still not a reason to end: the compositor keeps the session
        // covered either way, and ending would take the only process that can open it.
        assert_eq!(after_failure(0), AfterFailure::NothingLeftToDrawOn);
    }

    #[test]
    fn the_account_is_read_only_once_the_screen_is_covered_and_painted() {
        // Before `locked`, and after it but before a frame: reading now would block with the
        // desktop, or a blank lock screen, still in view.
        assert!(!may_decorate(false, false, false));
        assert!(!may_decorate(false, true, false));
        assert!(!may_decorate(true, false, false));
        // Covered and painted: the round trip costs a redraw and nothing else.
        assert!(may_decorate(true, true, false));
        // Once only, however it answered.
        assert!(!may_decorate(true, true, true));
    }

    #[test]
    fn a_picture_is_decoded_in_buffer_pixels_and_never_larger_than_the_surface() {
        // One to one: the logical size is the buffer size.
        assert_eq!(
            decode_size((1920.0, 1080.0), 1.0, (1920, 1080)),
            (1920, 1080)
        );
        // Doubled: twice the pixels, which is what the renderer will draw into.
        assert_eq!(
            decode_size((1920.0, 1080.0), 2.0, (3840, 2160)),
            (3840, 2160)
        );
        // A fraction rounds up rather than leaving an edge short of the buffer.
        assert_eq!(decode_size((100.5, 100.1), 1.25, (4000, 4000)), (126, 126));
        // Clamped both ways: never nothing, and never past the surface it is drawn on.
        assert_eq!(decode_size((0.0, 0.0), 1.0, (1920, 1080)), (1, 1));
        assert_eq!(
            decode_size((9000.0, 9000.0), 2.0, (1920, 1080)),
            (1920, 1080)
        );
        assert_eq!(
            decode_size((f32::NAN, f32::INFINITY), 2.0, (800, 600)),
            (1, 1)
        );
    }

    /// Every path the session tests' decoder was asked to read, in the order it read them.
    static READS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Numbers each settling request, so no two tests share one.
    static SETTLED: AtomicUsize = AtomicUsize::new(0);

    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="16" height="16" fill="red"/></svg>"#;

    /// The session tests' reader: no file system, every read counted, and a file named `refused`
    /// refused the way an unreadable picture is.
    fn picture(path: &Path) -> Result<Vec<u8>, String> {
        READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_path_buf());
        if path.ends_with("refused") {
            return Err("not an image".into());
        }
        Ok(SVG.to_vec())
    }

    fn reads_of(path: &Path) -> usize {
        READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|read| read.as_path() == path)
            .count()
    }

    /// A session as it stands once the screen is covered and a frame has reached it: the point
    /// the account is read. Its checker was never forked and there is no Wayland connection;
    /// its decoder is real, reading through [`picture`].
    fn covered_session(wallpaper: Option<&Path>, decorate: fn() -> Identity) -> LockSession {
        let model = Lockscreen::new("ada", None, wallpaper.map(Path::to_path_buf)).unwrap();
        let mut session = LockSession::new(
            model,
            Authenticator::gone().unwrap(),
            Theme::DEFAULT,
            decorate,
            None,
            false,
        );
        session.images = Some(WallpaperWorker::reading_with(picture).unwrap());
        session.locked = true;
        session.painted = true;
        session
    }

    /// What `try_render` does for a screen once its frame callback and renderer are in place:
    /// composes the scene, resolves its pictures and asks for the waiting portrait. What comes
    /// before needs a live surface and EGL, and nothing after it touches the decoder.
    fn compose_frame(session: &mut LockSession) {
        let (width, height) = (1920, 1080);
        let layout = Layout::for_surface(width, height);
        let mut composed = scene(&session.model, &layout, &session.theme);
        session.resolve_images(&mut composed, 1.0, width, height);
        session.request_portrait(
            (layout.avatar.width, layout.avatar.height),
            1.0,
            width,
            height,
        );
    }

    /// Takes the decoder's answers the way the loop does — when its descriptor says so — until
    /// `path` has been decoded.
    fn drain_until_decoded(session: &mut LockSession, path: &Path) {
        use crate::platform::timer::{POLLIN, PollFd, poll};
        let due = Instant::now() + Duration::from_secs(10);
        while !session.decoded.iter().any(|decoded| decoded.source == path) {
            assert!(Instant::now() < due, "the decoder never answered");
            let mut ready = PollFd {
                fd: session.images.as_ref().unwrap().fd(),
                events: POLLIN,
                revents: 0,
            };
            // SAFETY: one writable PollFd on the worker's own wake descriptor, bounded wait.
            unsafe { poll(&mut ready, 1, 100) };
            session.drain_images();
        }
    }

    /// Waits until the decoder has answered everything asked of it so far. Its one thread takes
    /// requests in order, so once a request made after them has been answered, they all have.
    fn settle(session: &mut LockSession) {
        let marker = PathBuf::from(format!(
            "/rhyven-test/lock-session/settled-{}",
            SETTLED.fetch_add(1, Ordering::SeqCst)
        ));
        assert!(session.images.as_ref().unwrap().submit(WallpaperRequest {
            path: marker.clone(),
            outputs: vec![(16, 16)],
        }));
        drain_until_decoded(session, &marker);
    }

    const ASKED_ONCE: &str = "/rhyven-test/lock-session/asked-once/portrait";
    const SHARED: &str = "/rhyven-test/lock-session/shared/wallpaper";
    const HANDED_OVER: &str = "/rhyven-test/lock-session/handed-over/portrait";
    const SHARED_REFUSED: &str = "/rhyven-test/lock-session/shared-refused/refused";

    fn greeting_with(avatar: &str) -> Identity {
        Identity {
            name: None,
            avatar: Some(PathBuf::from(avatar)),
        }
    }

    fn asked_once() -> Identity {
        greeting_with(ASKED_ONCE)
    }

    fn shared() -> Identity {
        greeting_with(SHARED)
    }

    fn handed_over() -> Identity {
        greeting_with(HANDED_OVER)
    }

    fn shared_refused() -> Identity {
        greeting_with(SHARED_REFUSED)
    }

    /// Every frame asks for the portrait still waiting, and the decoder reads it once: a
    /// request per frame would be a photograph decoded sixty times a second.
    #[test]
    fn the_waiting_portrait_is_read_once_however_many_frames_ask_for_it() {
        let portrait = Path::new(ASKED_ONCE);
        let mut session = covered_session(None, asked_once);
        session.decorate_once();
        assert_eq!(session.portrait.as_deref(), Some(portrait));
        assert!(
            session.model.avatar().is_none(),
            "not the model's before its decode"
        );

        for _ in 0..3 {
            compose_frame(&mut session);
        }
        settle(&mut session);

        assert_eq!(reads_of(portrait), 1);
    }

    /// A portrait that is the wallpaper's own file was decoded before the account was read, so
    /// it is the model's the moment the reading names it — not after a decode nobody asks for.
    #[test]
    fn a_portrait_already_decoded_as_the_wallpaper_is_the_models_at_once() {
        let path = Path::new(SHARED);
        let mut session = covered_session(Some(path), shared);
        compose_frame(&mut session);
        drain_until_decoded(&mut session, path);
        assert!(session.model.avatar().is_none());

        session.decorate_once();

        assert_eq!(session.model.avatar(), Some(path));
        assert_eq!(session.portrait, None, "nothing left waiting");
        compose_frame(&mut session);
        settle(&mut session);
        assert_eq!(reads_of(path), 1, "read once, as the wallpaper");
    }

    /// The loop's drain is what hands a decoded portrait over, and every screen is told it has
    /// something new to show.
    #[test]
    fn a_decoded_portrait_is_handed_to_the_model_and_every_screen_redrawn() {
        let path = Path::new(HANDED_OVER);
        let mut session = covered_session(None, handed_over);
        session.decorate_once();
        // A screen without its surface yet: a redraw marks it and draws nothing, which is all a
        // test without a compositor can see of one.
        session.outputs.push(LockOutput::new(1, ptr::null_mut()));
        assert!(!session.outputs[0].pacing.is_dirty());

        compose_frame(&mut session);
        drain_until_decoded(&mut session, path);

        assert_eq!(session.model.avatar(), Some(path));
        assert_eq!(session.portrait, None);
        assert!(
            session.outputs[0].pacing.is_dirty(),
            "the screen was not redrawn"
        );
    }

    /// A portrait that is the wallpaper's own file, after that file was already refused: the
    /// refusal it would wait for has come and gone, and nothing asks again. The placeholder
    /// stays, and the frames that follow do not turn into a decode per frame.
    #[test]
    fn a_portrait_sharing_a_refused_wallpaper_keeps_the_placeholder_and_is_not_asked_again() {
        let path = Path::new(SHARED_REFUSED);
        let mut session = covered_session(Some(path), shared_refused);
        compose_frame(&mut session);
        settle(&mut session);
        assert_eq!(reads_of(path), 1, "the wallpaper was asked for");

        session.decorate_once();
        for _ in 0..3 {
            compose_frame(&mut session);
        }
        settle(&mut session);

        assert_eq!(reads_of(path), 1, "the refused file was asked for again");
        assert!(session.model.avatar().is_none(), "the placeholder stays");
    }
}
