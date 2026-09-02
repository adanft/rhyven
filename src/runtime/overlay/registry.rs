//! A global bound from the registry, kept together with the name the registry gave it.
//!
//! Every optional protocol this session uses is two facts written as two fields: the proxy, and
//! the registry name it arrived under. The name exists for one reason — `wl_registry.global_remove`
//! names what went away, and matching it is how a session knows which of its proxies to destroy.
//!
//! Written as two fields ten times over, the two drifted. Some binds recorded the name before
//! checking whether the bind had actually returned a proxy, leaving a name for a global that was
//! never there; some removals cleared the name and some left it set beside a null pointer, and a
//! registry name the compositor later reuses would then match a global this session no longer has.
//!
//! Here they are one value. A bind that failed records nothing, a release clears both, and the
//! question `global_remove` asks — "is this mine?" — is answered by the thing that would know.

use std::ffi::c_void;

/// One optional global, and the registry name it was bound under.
///
/// The invariant is that the two agree: a proxy is present exactly when a name is. Nothing here
/// can be set independently, which is what the ten hand-written pairs could not promise.
pub(crate) struct Bound<T> {
    proxy: *mut T,
    name: Option<u32>,
}

impl<T> Bound<T> {
    /// Nothing bound yet.
    pub(crate) const fn absent() -> Self {
        Self {
            proxy: std::ptr::null_mut(),
            name: None,
        }
    }

    /// Records a bind, or records nothing when the registry did not hand a proxy back.
    ///
    /// The null check is the point. A bind can fail — a compositor may advertise a global it
    /// cannot serve — and a name kept for a proxy that never arrived is a name that will match a
    /// later removal and run a teardown for something that was never set up.
    pub(crate) fn bind(&mut self, proxy: *mut T, name: u32) {
        if proxy.is_null() {
            return;
        }
        self.proxy = proxy;
        self.name = Some(name);
    }

    /// A name claimed with no proxy behind it, which only a test can be in.
    ///
    /// A session cannot reach this state: `bind` refuses a null proxy, and that refusal is the
    /// invariant. A test has no compositor to bind against and still needs to drive the removal
    /// path, so it says so here rather than by assigning to a field the way it used to — which is
    /// what let the same state happen in production by accident.
    #[cfg(test)]
    pub(crate) fn claimed(name: u32) -> Self {
        Self {
            proxy: std::ptr::null_mut(),
            name: Some(name),
        }
    }

    /// Whether this is the global the registry has just removed.
    pub(crate) fn is(&self, name: u32) -> bool {
        self.name == Some(name)
    }

    /// Whether anything is bound.
    pub(crate) fn is_bound(&self) -> bool {
        !self.proxy.is_null()
    }

    /// The proxy, for a protocol call. Null when nothing is bound, which every caller already
    /// checks for because a global this session can run without may simply not be there.
    pub(crate) fn proxy(&self) -> *mut T {
        self.proxy
    }

    /// Gives up the proxy and forgets the name in one step, handing the pointer back so the
    /// caller can destroy it.
    ///
    /// Both or neither: leaving the name behind is what let a reused registry name match a global
    /// this session had already released.
    pub(crate) fn release(&mut self) -> *mut T {
        self.name = None;
        std::mem::replace(&mut self.proxy, std::ptr::null_mut())
    }

    /// The proxy as an untyped pointer, for the destroy calls that take one.
    pub(crate) fn release_raw(&mut self) -> *mut c_void {
        self.release().cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for a protocol object; nothing here dereferences it.
    struct Proxy;

    fn some_proxy() -> *mut Proxy {
        // A non-null address that is never read, only compared and replaced.
        std::ptr::dangling_mut()
    }

    #[test]
    fn nothing_is_bound_to_begin_with() {
        let bound: Bound<Proxy> = Bound::absent();
        assert!(!bound.is_bound());
        assert!(bound.proxy().is_null());
        assert!(!bound.is(7), "an unbound global answers to no name");
    }

    /// The pair moves together, which is the whole reason this is one value.
    #[test]
    fn a_bind_records_the_proxy_and_its_name_at_once() {
        let mut bound = Bound::absent();
        bound.bind(some_proxy(), 7);
        assert!(bound.is_bound());
        assert!(bound.is(7));
        assert!(!bound.is(8), "and answers to no other name");
    }

    /// A bind that returned nothing must record nothing.
    ///
    /// The hand-written version set the name first and checked the pointer after, so a global the
    /// compositor advertised but could not serve left a name behind. That name matches the next
    /// removal that carries it, and runs a teardown for a global that was never bound.
    #[test]
    fn a_bind_that_failed_leaves_no_name_behind() {
        let mut bound: Bound<Proxy> = Bound::absent();
        bound.bind(std::ptr::null_mut(), 7);
        assert!(!bound.is_bound());
        assert!(
            !bound.is(7),
            "a global that never arrived must not answer to its name"
        );
    }

    /// Releasing hands the proxy back and forgets the name in the same step.
    ///
    /// A registry name is reusable once its global is gone. Keeping it beside a null proxy means
    /// the next global to arrive under that number is matched as this one and torn down with it.
    #[test]
    fn a_release_gives_up_the_proxy_and_the_name_together() {
        let mut bound = Bound::absent();
        bound.bind(some_proxy(), 7);

        let proxy = bound.release();
        assert!(
            !proxy.is_null(),
            "the caller is handed what it must destroy"
        );
        assert!(!bound.is_bound());
        assert!(
            !bound.is(7),
            "a released global must not match its old name again"
        );
        assert!(
            bound.release().is_null(),
            "and releasing twice yields nothing"
        );
    }

    #[test]
    fn a_rebind_answers_to_the_new_name_only() {
        let mut bound = Bound::absent();
        bound.bind(some_proxy(), 7);
        bound.release();
        bound.bind(some_proxy(), 9);
        assert!(bound.is(9));
        assert!(!bound.is(7));
    }
}
