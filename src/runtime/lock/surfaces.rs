//! One output's share of the lock: its surface, its size, and whether it may be drawn on yet.
//!
//! Separate from the session because the bookkeeping is where the protocol's two hard rules live,
//! and both are testable without a compositor. A lock surface may not be committed before its
//! first configure is acknowledged, and every output must have exactly one for as long as the
//! lock is held — a second on the same output is a protocol error, and an output left without one
//! is a screen the compositor paints its own colour over.

use crate::platform::wayland::{
    ext_session_lock_surface_v1, wl_callback, wl_output, wl_surface, wp_fractional_scale_v1,
    wp_viewport,
};
use crate::render::Renderer;
use crate::runtime::overlay::pacing::RenderPacing;
use crate::runtime::surface_scale::SurfaceScale;
use std::ptr;
use std::time::Duration;

/// Whether a lock surface has been told its size yet.
///
/// Two states, not the overlay's four: an overlay unmaps itself to run background work, and a
/// lock surface that could be unmapped would be a lock screen that can be taken off the screen
/// while the session is still locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Attach {
    /// No configure has been acknowledged. Committing a buffer here is `commit_before_first_ack`.
    #[default]
    AwaitingConfigure,
    /// A configure has been acknowledged and the next commit must carry exactly its size.
    Configured,
}

impl Attach {
    /// Whether a buffer may be attached and committed.
    pub(super) fn can_attach_buffer(self) -> bool {
        self == Self::Configured
    }

    /// Records that a configure has been acknowledged.
    pub(super) fn acknowledge_configure(&mut self) {
        *self = Self::Configured;
    }
}

/// Everything one output owns while the session is locked.
pub(super) struct LockOutput {
    /// The registry name the output arrived under, which is what `global_remove` names.
    pub(super) name: u32,
    pub(super) proxy: *mut wl_output,
    /// Set once the output's first `done` has arrived, which is when its properties are coherent
    /// and a surface may be made for it.
    pub(super) described: bool,
    pub(super) surface: *mut wl_surface,
    pub(super) lock_surface: *mut ext_session_lock_surface_v1,
    pub(super) viewport: *mut wp_viewport,
    pub(super) fractional_scale: *mut wp_fractional_scale_v1,
    pub(super) preferred_fractional_scale: u32,
    pub(super) integer_scale: i32,
    pub(super) scale: SurfaceScale,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) attach: Attach,
    pub(super) pacing: RenderPacing,
    pub(super) renderer: Option<Renderer>,
    pub(super) frame_callback: *mut wl_callback,
    /// When the outstanding frame callback was asked for, on the session's own clock. Kept so a
    /// callback that is never answered can be given up on: the compositor drops one when it
    /// blanks an output, and nothing else would ever hand this screen back its eligibility.
    pub(super) frame_since: Option<Duration>,
    /// How many frame callbacks have been given up on in a row with nothing new to show between.
    ///
    /// A blanked output is not paced at all, so the frame the recovery asks for goes unanswered
    /// too. Counting the attempts is what lets each one wait longer than the last: the first few
    /// land inside the seconds a machine takes to bring its GPU back, and a screen that stays
    /// dark all night is drawn a dozen times rather than thousands.
    pub(super) stall_attempts: u32,
    /// Whether frames are still attempted for this output. Cleared when one fails, so a screen
    /// this shell cannot draw on costs that screen and not the lock; set again by the next
    /// configure, which is the compositor saying this output is worth another try.
    pub(super) drawable: bool,
}

impl LockOutput {
    /// A newly announced output, with nothing made for it yet.
    pub(super) fn new(name: u32, proxy: *mut wl_output) -> Self {
        Self {
            name,
            proxy,
            described: false,
            surface: ptr::null_mut(),
            lock_surface: ptr::null_mut(),
            viewport: ptr::null_mut(),
            fractional_scale: ptr::null_mut(),
            // The protocol's neutral scale: one hundred and twenty is one to one.
            preferred_fractional_scale: 120,
            integer_scale: 1,
            scale: SurfaceScale::Integer(1),
            width: 0,
            height: 0,
            attach: Attach::default(),
            pacing: RenderPacing::default(),
            renderer: None,
            frame_callback: ptr::null_mut(),
            frame_since: None,
            stall_attempts: 0,
            drawable: true,
        }
    }

    /// Whether this output already carries a lock surface.
    pub(super) fn has_surface(&self) -> bool {
        !self.lock_surface.is_null()
    }

    /// Whether this output is ready to be given one: described by the compositor, and without one.
    pub(super) fn wants_surface(&self) -> bool {
        self.described && !self.has_surface()
    }

    /// Records the frame callback this output has just asked for, and the moment it asked.
    pub(super) fn frame_submitted(&mut self, callback: *mut wl_callback, now: Duration) {
        self.frame_callback = callback;
        self.frame_since = Some(now);
        self.pacing.mark_frame_submitted();
    }

    /// Records that the callback was answered, which is what earns the next frame.
    pub(super) fn frame_answered(&mut self) {
        self.frame_callback = ptr::null_mut();
        self.frame_since = None;
        // Pacing resumed, so the next silence is a new one and waits from the start again.
        self.stall_attempts = 0;
        self.pacing.accept_frame_completion();
    }

    /// Stops believing in a frame callback that was never answered, handing it back to destroy.
    ///
    /// The work is kept, unlike [`Self::stop_drawing`]: nothing failed here and the screen still
    /// wants the frame it was denied, so the pacing is released and the surface marked dirty
    /// again in one move rather than left clean for a redraw that has no reason to come.
    pub(super) fn give_up_on_frame(&mut self) -> *mut wl_callback {
        self.frame_since = None;
        self.stall_attempts = self.stall_attempts.saturating_add(1);
        self.pacing.reset();
        self.pacing.mark_dirty();
        std::mem::replace(&mut self.frame_callback, ptr::null_mut())
    }

    /// Marks this output as having something new to show.
    ///
    /// Deliberately does not shorten the wait a stalled screen is serving. New content is this
    /// process deciding its own picture changed — the clock turning, a photograph finishing its
    /// decode — and says nothing about whether the compositor is answering again. Treating it as
    /// though it did would restart the doubling every minute and undo the whole schedule.
    pub(super) fn content_changed(&mut self) {
        self.pacing.mark_dirty();
    }

    /// Marks this output as having been spoken to from outside: a configure, a scale, a key.
    ///
    /// That is evidence the compositor is dealing with this output again, so a screen part-way
    /// through a lengthening silence starts over and is drawn at once rather than in an hour.
    pub(super) fn compositor_spoke(&mut self) {
        self.stall_attempts = 0;
        self.content_changed();
    }

    /// Takes this output out of the drawing set, handing back the frame callback to destroy.
    ///
    /// The pacing is released with it. A render that failed committed no buffer, so the callback
    /// it had already asked for can never be answered, and an output left waiting on it would
    /// stay blank for the rest of the lock — including through the configure meant to revive it.
    pub(super) fn stop_drawing(&mut self) -> *mut wl_callback {
        self.drawable = false;
        self.renderer = None;
        self.frame_since = None;
        self.pacing.reset();
        std::mem::replace(&mut self.frame_callback, ptr::null_mut())
    }

    /// Whether a frame may be drawn for this output now.
    ///
    /// The surface is asked about first because an output can outlive it: a removed output has
    /// its surface destroyed before the output itself, and the roundtrip in that teardown can
    /// dispatch a scale event that asks this same question on the way past.
    pub(super) fn can_render(&self) -> bool {
        !self.surface.is_null()
            && self.drawable
            && self.attach.can_attach_buffer()
            && self.pacing.can_render(self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::{Attach, LockOutput};
    use std::ptr;
    use std::time::Duration;

    /// An output as it stands once it has been given a surface, which is the only state any of
    /// the drawing questions are asked in.
    fn output(name: u32) -> LockOutput {
        let mut output = LockOutput::new(name, ptr::dangling_mut());
        output.surface = ptr::dangling_mut();
        output
    }

    #[test]
    fn nothing_may_be_committed_before_the_first_configure_is_acknowledged() {
        let mut attach = Attach::default();
        assert!(!attach.can_attach_buffer());

        attach.acknowledge_configure();
        assert!(attach.can_attach_buffer());
    }

    #[test]
    fn an_output_wants_a_surface_only_once_it_is_described_and_has_none() {
        let mut output = output(7);
        // Announced but not yet described: its size and scale are not coherent, so a surface
        // made now would be configured against properties still arriving.
        assert!(!output.wants_surface());

        output.described = true;
        assert!(output.wants_surface());

        output.lock_surface = ptr::dangling_mut();
        // Exactly one per output: asking twice is what the protocol calls `duplicate_output`.
        assert!(!output.wants_surface());
        assert!(output.has_surface());
    }

    #[test]
    fn a_dirty_output_draws_only_after_it_is_configured_and_sized() {
        let mut output = output(1);
        output.pacing.mark_dirty();
        output.width = 1920;
        output.height = 1080;
        assert!(!output.can_render());

        output.attach.acknowledge_configure();
        assert!(output.can_render());

        // A frame in flight is one callback at a time, and a surface with no size has nothing
        // to draw into.
        output.pacing.mark_frame_submitted();
        assert!(!output.can_render());
        output.pacing.accept_frame_completion();
        output.width = 0;
        assert!(!output.can_render());
    }

    #[test]
    fn an_output_whose_surface_has_gone_is_not_drawn_on() {
        let mut output = output(9);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();
        output.pacing.mark_dirty();
        assert!(output.can_render());

        // Everything else still says yes — the size, the configure, the pacing — which is why
        // the surface has to be asked at all.
        output.surface = ptr::null_mut();
        assert!(!output.can_render());
    }

    /// A callback the compositor never answers is given up on, and the frame it was denied is
    /// still owed: the pacing opens and the surface is dirty again in the same move.
    #[test]
    fn a_frame_callback_that_is_given_up_on_leaves_the_screen_wanting_its_frame() {
        let mut output = output(4);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();
        output.pacing.mark_dirty();
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(3));
        assert!(!output.can_render());
        assert_eq!(output.frame_since, Some(Duration::from_secs(3)));

        assert!(!output.give_up_on_frame().is_null());

        assert_eq!(output.frame_since, None);
        assert!(output.frame_callback.is_null());
        assert!(output.can_render(), "the denied frame is still owed");
        // Unlike a failed render, nothing here doubts the screen.
        assert!(output.drawable);
        // But the silence is counted, so the next attempt for it waits longer.
        assert_eq!(output.stall_attempts, 1);
    }

    /// What a run of silences counts up to, and the two things that start the count over.
    ///
    /// The count is what makes each attempt wait longer than the last: the recovery's own frame
    /// goes unanswered on a screen nothing is pacing, and without counting them the attempts
    /// would stay a second apart all night. Something new to show, or the compositor pacing the
    /// screen again, means the next silence is a new one and waits from the start.
    #[test]
    fn a_run_of_silences_counts_up_and_new_content_starts_it_over() {
        let mut output = output(6);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();
        output.pacing.mark_dirty();

        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(1));
        output.give_up_on_frame();
        assert_eq!(output.stall_attempts, 1);

        // The frame the recovery asked for goes unanswered too, and marks nothing new.
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(2));
        output.give_up_on_frame();
        assert_eq!(output.stall_attempts, 2, "still the same silence");

        // The turn of the minute repaints without shortening the silence: this process deciding
        // its own picture changed is not the compositor answering.
        output.content_changed();
        assert_eq!(output.stall_attempts, 2, "still the same silence");
        assert!(output.can_render());

        // A key or a configure is somebody outside acting, and does start the waiting over.
        output.compositor_spoke();
        assert_eq!(output.stall_attempts, 0);

        // As does the compositor answering again, which is pacing resumed.
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(3));
        output.give_up_on_frame();
        assert_eq!(output.stall_attempts, 1);
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(4));
        output.frame_answered();
        assert_eq!(output.stall_attempts, 0);
    }

    /// A blanked screen through a night the clock keeps ticking through.
    ///
    /// The loop wakes at every minute boundary whatever else is happening, and repaints. Counting
    /// the give-ups against a real output rather than against the schedule alone is what proves
    /// the repaint does not put the waiting back to a second: if it did, this would run into the
    /// thousands and cost the battery the lock is guarding.
    #[test]
    fn the_turn_of_the_minute_does_not_restart_a_night_long_silence() {
        const NIGHT: u64 = 8 * 60 * 60;

        let mut output = output(7);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();

        let mut given_up = 0;
        let mut waiting_since = 0;
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(0));
        for second in 1..=NIGHT {
            if second % 60 == 0 {
                // What `tick_clock` does every minute: a new reading, painted.
                output.content_changed();
            }
            // What the recovery does once the silence it is serving has run out.
            if second - waiting_since >= 1 << output.stall_attempts.min(14) {
                output.give_up_on_frame();
                given_up += 1;
                waiting_since = second;
                output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(second));
            }
        }

        assert_eq!(given_up, 14, "draws in a night of minutes turning");
    }

    #[test]
    fn an_answered_frame_callback_earns_the_next_one() {
        let mut output = output(5);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();
        output.pacing.mark_dirty();
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(1));

        output.frame_answered();

        assert_eq!(
            output.frame_since, None,
            "nothing is outstanding to give up"
        );
        assert!(output.frame_callback.is_null());
        assert!(output.can_render());
    }

    #[test]
    fn an_output_that_failed_a_frame_draws_again_after_the_next_configure() {
        let mut output = output(3);
        output.width = 1920;
        output.height = 1080;
        output.attach.acknowledge_configure();
        output.pacing.mark_dirty();
        // The render path asks for its callback before it draws, so a frame that fails leaves
        // one outstanding that no commit will ever answer.
        output.frame_submitted(ptr::dangling_mut(), Duration::from_secs(2));

        assert!(!output.stop_drawing().is_null());
        assert!(!output.can_render());

        // The next configure is the compositor saying this output is worth another try, and it
        // has to be able to take it.
        output.drawable = true;
        output.pacing.mark_dirty();
        assert!(output.can_render());
    }
}
