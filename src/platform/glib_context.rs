//! A private GLib main context, driven by a `poll()` loop this process already runs.
//!
//! Anything built on GDBus dispatches through a GLib main context, and GLib's own default context
//! is iterated by nobody here. A connection attached to it would send fine and never receive: no
//! signal, no incoming method call, no reply to an asynchronous request. So each loop that needs
//! GDBus owns one of these, pushes it as thread-default while creating its connections, and folds
//! its descriptors into the same `poll()` it was already making.
//!
//! Two loops need that today — the resident runtime and the overlay — which is why this is its own
//! module rather than a detail of whichever one grew it first.

use std::ffi::{c_int, c_uint, c_void};

/// GLib hands back one descriptor per source it is waiting on. Sixteen is far past what a handful
//  of bus connections produce, and a fixed buffer means the query cannot allocate under the loop.
const MAX_POLLFDS: usize = 16;

/// `G_MAIN_CONTEXT_FLAGS_OWNERLESS_POLLING` — this context is polled by whoever holds it, which is
/// exactly what the prepare/query/check/dispatch cycle below does.
const OWNERLESS_POLLING: c_uint = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct GPollFd {
    fd: c_int,
    events: u16,
    revents: u16,
}

unsafe extern "C" {
    fn g_main_context_new_with_flags(flags: c_uint) -> *mut c_void;
    fn g_main_context_unref(context: *mut c_void);
    fn g_main_context_push_thread_default(context: *mut c_void);
    fn g_main_context_pop_thread_default(context: *mut c_void);
    fn g_main_context_acquire(context: *mut c_void) -> c_int;
    fn g_main_context_release(context: *mut c_void);
    fn g_main_context_prepare(context: *mut c_void, priority: *mut c_int) -> c_int;
    fn g_main_context_query(
        context: *mut c_void,
        priority: c_int,
        timeout: *mut c_int,
        fds: *mut GPollFd,
        n_fds: c_int,
    ) -> c_int;
    fn g_main_context_check(
        context: *mut c_void,
        priority: c_int,
        fds: *mut GPollFd,
        n_fds: c_int,
    ) -> c_int;
    fn g_main_context_dispatch(context: *mut c_void);
    fn g_main_context_iteration(context: *mut c_void, may_block: c_int) -> c_int;
}

/// A GLib main context nothing else shares.
pub(crate) struct GlibContext {
    context: *mut c_void,
}

/// An acquired prepare/query transaction.
///
/// Holding one means this thread owns the context, and owning it means every path out of the scope
/// has to give it back. That used to be the caller's job and the caller could forget — the
/// notification loop had a `?` between acquiring and completing, which on that error path left the
/// context held. Releasing on drop turns the rule into something the type enforces, so an early
/// return added later cannot reintroduce it.
pub(crate) struct GlibPoll {
    /// The context this transaction holds, released on drop unless completed.
    context: *mut c_void,
    /// Set once `complete` has released it, so drop does not release twice.
    completed: bool,
    priority: c_int,
    ready: bool,
    timeout: c_int,
    fds: [GPollFd; MAX_POLLFDS],
    count: usize,
}

impl Drop for GlibPoll {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        // SAFETY: this transaction acquired the context and is the only thing releasing it.
        unsafe { g_main_context_release(self.context) };
    }
}

impl GlibPoll {
    /// The descriptors to add to this cycle's `poll()`, in order.
    pub(crate) fn fds(&self) -> impl Iterator<Item = (c_int, i16)> + '_ {
        self.fds[..self.count]
            .iter()
            .map(|fd| (fd.fd, fd.events as i16))
    }

    /// How long GLib is willing to wait, in milliseconds. Zero when it already has work ready,
    /// which is what keeps a dispatch from being deferred until some unrelated descriptor wakes.
    pub(crate) fn timeout(&self) -> c_int {
        if self.ready { 0 } else { self.timeout }
    }

    pub(crate) fn count(&self) -> usize {
        self.count
    }
}

impl GlibContext {
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: GLib allocates a private main context; it is released by Drop.
        let context = unsafe { g_main_context_new_with_flags(OWNERLESS_POLLING) };
        (!context.is_null()).then_some(Self { context })
    }

    /// The raw context, for the few FFI calls that still name it directly.
    pub(crate) fn as_raw(&self) -> *mut c_void {
        self.context
    }

    /// Dispatches whatever the context has queued, without waiting for more.
    ///
    /// For a thread that paces itself — a worker sleeping on its own condition variable — this is
    /// the whole main-loop obligation: everything GLib queued since the last call runs now, on
    /// this thread, and the call returns at once either way.
    pub(crate) fn iterate(&self) {
        // SAFETY: the context is owned by this type; a zero `may_block` makes this a bounded
        // dispatch rather than a wait.
        unsafe { g_main_context_iteration(self.context, 0) };
    }

    /// Runs `body` with this context pushed as thread-default.
    ///
    /// Anything GLib creates inside binds its dispatch here, and therefore to the poll cycle this
    /// process already drives.
    pub(crate) fn with_thread_default<T>(&self, body: impl FnOnce() -> T) -> T {
        // SAFETY: the context is owned by this type and pushed and popped on the same thread,
        // strictly around `body`, so the thread-default stack is left exactly as it was found.
        unsafe { g_main_context_push_thread_default(self.context) };
        let produced = body();
        // SAFETY: as above — this pops the context pushed immediately before.
        unsafe { g_main_context_pop_thread_default(self.context) };
        produced
    }

    /// Acquires the context and asks it what to wait on.
    pub(crate) fn prepare_poll(&self) -> Result<GlibPoll, String> {
        // SAFETY: this private context is only acquired and dispatched by this same thread.
        if unsafe { g_main_context_acquire(self.context) } == 0 {
            return Err("GLib context is owned unexpectedly".into());
        }
        // From here on the plan owns the acquisition, so every exit releases it by dropping.
        let mut plan = GlibPoll {
            context: self.context,
            completed: false,
            priority: 0,
            ready: false,
            timeout: -1,
            fds: [GPollFd {
                fd: -1,
                events: 0,
                revents: 0,
            }; MAX_POLLFDS],
            count: 0,
        };
        // SAFETY: context is acquired for this thread and priority is writable.
        plan.ready = unsafe { g_main_context_prepare(self.context, &mut plan.priority) } != 0;
        // SAFETY: the fixed buffer has room for MAX_POLLFDS descriptors.
        let count = unsafe {
            g_main_context_query(
                self.context,
                plan.priority,
                &mut plan.timeout,
                plan.fds.as_mut_ptr(),
                MAX_POLLFDS as c_int,
            )
        };
        let Ok(count) = usize::try_from(count) else {
            return Err("GLib returned an invalid pollfd count".into());
        };
        if count > MAX_POLLFDS {
            return Err("GLib pollfd budget exceeded".into());
        }
        plan.count = count;
        Ok(plan)
    }

    /// Feeds the poll results back and dispatches whatever became ready.
    pub(crate) fn complete_poll(&self, mut plan: GlibPoll, revents: &[i16]) -> Result<(), String> {
        if revents.len() != plan.count {
            // Dropping the plan here is what gives the context back.
            return Err("GLib poll result count changed".into());
        }
        for (source, revents) in plan.fds[..plan.count].iter_mut().zip(revents) {
            source.revents = *revents as u16;
        }
        // SAFETY: the descriptors and priority came from this acquired context's own query.
        if unsafe {
            g_main_context_check(
                self.context,
                plan.priority,
                plan.fds.as_mut_ptr(),
                plan.count as c_int,
            )
        } != 0
            || plan.ready
        {
            // SAFETY: check or prepare reported ready work for this acquired context.
            unsafe { g_main_context_dispatch(self.context) };
        }
        // SAFETY: prepare_poll acquired this private context.
        unsafe { g_main_context_release(self.context) };
        plan.completed = true;
        Ok(())
    }
}

impl Drop for GlibContext {
    fn drop(&mut self) {
        // SAFETY: this type created the context and holds the only reference.
        unsafe { g_main_context_unref(self.context) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        /// Only the release-balance tests need this; nothing in the product asks.
        fn g_main_context_is_owner(context: *mut c_void) -> c_int;
    }

    fn owns(context: &GlibContext) -> bool {
        // SAFETY: reading ownership of a context this type owns, on its own thread.
        unsafe { g_main_context_is_owner(context.as_raw()) != 0 }
    }

    #[test]
    fn abandoning_a_poll_plan_gives_the_context_back() {
        // A loop acquires the context, then prepares its other sources, and that step can fail.
        // It used to return through `?` with the context still held. Releasing on drop is what
        // makes the early return safe, so this asserts the balance rather than the call order.
        let context = GlibContext::new().expect("GLib always allocates a context");
        assert!(!owns(&context), "a fresh context is owned by nobody");

        let plan = context.prepare_poll().expect("it should be free");
        assert!(owns(&context), "a live plan holds it");
        drop(plan);

        assert!(!owns(&context), "dropping the plan must release it");
    }

    #[test]
    fn completing_a_poll_plan_releases_exactly_once() {
        // Drop still runs after `complete_poll`, so the flag it sets is the only thing keeping the
        // context from being released twice — and a double release would hand it to another owner.
        let context = GlibContext::new().expect("GLib always allocates a context");
        let plan = context.prepare_poll().expect("it should be free");
        let revents = vec![0i16; plan.count()];

        context
            .complete_poll(plan, &revents)
            .expect("a poll with no events is an ordinary quiet cycle");

        assert!(!owns(&context), "completing releases it");
        // Had drop released a second time the context would now be unowned but corrupt, and this
        // next acquisition is what would fail.
        drop(
            context
                .prepare_poll()
                .expect("the context must still be acquirable afterwards"),
        );
    }

    #[test]
    fn the_pollfd_budget_is_fixed() {
        // A fixed buffer is what keeps the per-cycle query from allocating, so the size is part
        // of the contract rather than an implementation detail to be tuned quietly.
        assert_eq!(MAX_POLLFDS, 16);
    }

    #[test]
    fn an_idle_context_asks_to_wait_forever_rather_than_to_spin() {
        // A context with no sources must report no timeout, or every loop folding it in would
        // wake continuously for work that is never there.
        let context = GlibContext::new().expect("GLib always allocates a context");

        let plan = context.prepare_poll().expect("it should be free");

        assert_eq!(plan.timeout(), -1);
        // Not zero descriptors: a context always watches its own wakeup pipe, which is how
        // another thread makes it return. What matters is that it fits the fixed buffer.
        assert!(plan.count() <= MAX_POLLFDS);
    }
}
