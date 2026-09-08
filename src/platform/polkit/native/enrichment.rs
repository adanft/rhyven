//! One optional async operation at a time on the native owner's private GLib context.
use super::*;
use crate::features::authentication::enrichment::{
    Enrichment, LABEL_LIMIT, POLICY_LIMIT, Policy, display_text,
};
use crate::platform::gvariant::Variant;

const BUDGET_MS: u32 = 2000;
const POLICY_SCAN_LIMIT: usize = 256;
const PROPERTY_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Policy,
    Bus,
    Account(Identity),
    Done,
}

struct Work {
    result: Enrichment,
    offered: Vec<Identity>,
    step: Step,
    pending: Option<Step>,
    cancelled: bool,
    expired: bool,
    published: bool,
}

enum Completion {
    Policy(Policy),
    Bus(bool),
    Account(Option<Text>),
}

impl Work {
    fn new(request: &Request) -> Self {
        Self {
            result: Enrichment::empty(request),
            offered: request.identities().to_vec(),
            step: Step::Policy,
            pending: None,
            cancelled: false,
            expired: false,
            published: false,
        }
    }
    fn next(&mut self) -> Option<Step> {
        if self.cancelled || self.expired || self.pending.is_some() || self.step == Step::Done {
            return None;
        }
        self.pending = Some(self.step);
        Some(self.step)
    }
    fn complete(&mut self, id: RequestId, step: Step, completion: Completion) -> bool {
        if self.result.request != id || self.pending != Some(step) {
            return false;
        }
        self.pending = None;
        if self.cancelled || self.expired {
            return false;
        }
        match (step, completion) {
            (Step::Policy, Completion::Policy(policy)) => {
                self.result.policy = policy;
                self.step = if self.offered.len() > 1 {
                    Step::Bus
                } else {
                    Step::Done
                };
            }
            (Step::Bus, Completion::Bus(available)) => {
                self.step = if available {
                    self.offered
                        .first()
                        .copied()
                        .map_or(Step::Done, Step::Account)
                } else {
                    Step::Done
                };
            }
            (Step::Account(uid), Completion::Account(label)) => {
                let Some(index) = self.offered.iter().position(|offered| *offered == uid) else {
                    return false;
                };
                if let Some(label) = label {
                    self.result.accounts.push((uid, label));
                }
                self.step = self
                    .offered
                    .get(index + 1)
                    .copied()
                    .map_or(Step::Done, Step::Account);
            }
            _ => {
                self.step = Step::Done;
                return false;
            }
        }
        true
    }
    fn publication(&mut self) -> Option<Enrichment> {
        if self.cancelled || self.published || (!self.expired && self.step != Step::Done) {
            return None;
        }
        self.published = true;
        Some(self.result.clone())
    }
}

#[derive(Default)]
struct State {
    work: Option<Work>,
    bus: Option<Object>,
    cancellable: Option<Object>,
    cancellation_sent: bool,
}

struct Deadline(Ptr);
impl Drop for Deadline {
    fn drop(&mut self) {
        // SAFETY: one owned GSource reference; destruction also drops its callback Rc.
        unsafe {
            g_source_destroy(self.0);
            g_source_unref(self.0);
        }
    }
}

pub(super) struct Enricher {
    state: Rc<RefCell<State>>,
    deadline: Option<Deadline>,
    last_request: u64,
    sender: SyncSender<Enrichment>,
}

impl Enricher {
    pub(super) fn new(sender: SyncSender<Enrichment>) -> Self {
        Self {
            state: Rc::new(RefCell::new(State::default())),
            deadline: None,
            last_request: 0,
            sender,
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.state
            .borrow()
            .work
            .as_ref()
            .is_some_and(|w| w.pending.is_some())
    }
    pub(super) fn cancel(&mut self) {
        if let Some(work) = &mut self.state.borrow_mut().work {
            work.cancelled = true;
        }
        cancel_native(&self.state);
        self.deadline = None;
    }
    pub(super) fn poll(
        &mut self,
        request: Option<&Request>,
        authority: Ptr,
        context: &GlibContext,
        shared: &Shared,
    ) {
        self.poll_with(request, context, shared, |enricher, id, step| {
            enricher.issue(id, step, authority)
        });
    }

    fn poll_with(
        &mut self,
        request: Option<&Request>,
        context: &GlibContext,
        shared: &Shared,
        issue: impl FnOnce(&Self, RequestId, Step),
    ) {
        let current = self.state.borrow().work.as_ref().map(|w| w.result.request);
        if current != request.map(|r| r.id) {
            self.cancel();
            // Never replace callback storage or grow a second operation while cancellation settles.
            if self.pending() {
                return;
            }
            *self.state.borrow_mut() = State::default();
        }
        let Some(request) = request else {
            return;
        };
        if self.state.borrow().work.is_none() {
            if request.id.0 <= self.last_request {
                return;
            }
            self.last_request = request.id.0;
            // SAFETY: owner-thread local cancellable/source allocations, no synchronous bus lookup.
            let cancellable = unsafe { g_cancellable_new() };
            if cancellable.is_null() {
                return;
            }
            *self.state.borrow_mut() = State {
                work: Some(Work::new(request)),
                cancellable: Some(Object(cancellable)),
                ..State::default()
            };
            self.arm_deadline(context);
        }
        let publication = self
            .state
            .borrow_mut()
            .work
            .as_mut()
            .and_then(Work::publication);
        if let Some(extra) = publication {
            // Optional metadata has its own single slot. A full slot costs metadata, not auth.
            if self.sender.try_send(extra).is_ok() {
                shared.wake.signal();
            }
            self.deadline = None;
        }
        let step = self.state.borrow_mut().work.as_mut().and_then(Work::next);
        if let Some(step) = step {
            issue(self, request.id, step);
        }
    }
    fn arm_deadline(&mut self, context: &GlibContext) {
        // SAFETY: source is attached explicitly to this owner's context, never the default context.
        unsafe {
            let source = g_timeout_source_new(BUDGET_MS);
            if source.is_null() {
                self.cancel();
                return;
            }
            let data = Box::into_raw(Box::new(Rc::clone(&self.state))).cast();
            g_source_set_callback(source, Some(expired), data, Some(drop_deadline));
            self.deadline = Some(Deadline(source));
            if g_source_attach(source, context.as_ptr()) == 0 {
                self.cancel();
            }
        }
    }
    fn issue(&self, id: RequestId, step: Step, authority: Ptr) {
        let (cancellable, bus) = {
            let state = self.state.borrow();
            (
                state.cancellable.as_ref().map_or(ptr::null_mut(), |o| o.0),
                state.bus.as_ref().map_or(ptr::null_mut(), |o| o.0),
            )
        };
        let data = Box::into_raw(Box::new(CallbackData {
            state: Rc::clone(&self.state),
            id,
            step,
        }))
        .cast();
        // SAFETY: objects stay in State until this callback completes. GIO dispatches on the
        // current private thread-default context; all arguments are copied by the async APIs.
        unsafe {
            match step {
                Step::Policy => polkit_authority_enumerate_actions(
                    authority,
                    cancellable,
                    Some(completed),
                    data,
                ),
                Step::Bus => g_bus_get(1, cancellable, Some(completed), data), // G_BUS_TYPE_SYSTEM
                Step::Account(uid) => {
                    let path =
                        std::ffi::CString::new(format!("/org/freedesktop/Accounts/User{}", uid.0));
                    let Ok(path) = path else {
                        drop(Box::from_raw(data.cast::<CallbackData>()));
                        return;
                    };
                    g_dbus_connection_call(
                        bus,
                        c"org.freedesktop.Accounts".as_ptr(),
                        path.as_ptr(),
                        c"org.freedesktop.DBus.Properties".as_ptr(),
                        c"GetAll".as_ptr(),
                        g_variant_new(c"(s)".as_ptr(), c"org.freedesktop.Accounts.User".as_ptr()),
                        ptr::null(),
                        1,
                        BUDGET_MS as c_int,
                        cancellable,
                        Some(completed),
                        data,
                    ); // NO_AUTO_START
                }
                Step::Done => {
                    drop(Box::from_raw(data.cast::<CallbackData>()));
                }
            }
        }
    }
}

impl Drop for Enricher {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn cancel_native(state: &Rc<RefCell<State>>) {
    let cancellable = {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if state.cancellation_sent {
            return;
        }
        state.cancellation_sent = true;
        // SAFETY: retain independently so synchronous cancellation signals cannot invalidate it.
        state
            .cancellable
            .as_ref()
            .map(|o| Object(unsafe { g_object_ref(o.0) }))
    };
    if let Some(cancellable) = cancellable {
        // SAFETY: no RefCell borrow is held across a native callback-producing operation.
        unsafe { g_cancellable_cancel(cancellable.0) };
    }
}

unsafe extern "C" fn expired(data: Ptr) -> c_int {
    // SAFETY: GSource owns this boxed Rc until its destroy notifier runs.
    let state = unsafe { &*data.cast::<Rc<RefCell<State>>>() };
    if let Ok(mut state) = state.try_borrow_mut()
        && let Some(work) = &mut state.work
    {
        work.expired = true;
    }
    cancel_native(state);
    0 // G_SOURCE_REMOVE: one deadline for the entire metadata batch, not a periodic poll.
}
unsafe extern "C" fn drop_deadline(data: Ptr) {
    // SAFETY: exactly the Box transferred to g_source_set_callback.
    unsafe {
        drop(Box::from_raw(data.cast::<Rc<RefCell<State>>>()));
    }
}

struct CallbackData {
    state: Rc<RefCell<State>>,
    id: RequestId,
    step: Step,
}

unsafe extern "C" fn completed(source: Ptr, result: Ptr, data: Ptr) {
    // SAFETY: async callback owns this one Box; no runtime or borrowed Owner pointer is stored.
    let callback = unsafe { Box::from_raw(data.cast::<CallbackData>()) };
    let mut error = ptr::null_mut();
    let mut bus = None;
    // Finish even cancelled/stale operations to release native results and error allocations.
    let completion = unsafe {
        match callback.step {
            Step::Policy => {
                let list = polkit_authority_enumerate_actions_finish(source, result, &mut error);
                let action = callback.state.try_borrow().ok().and_then(|state| {
                    state
                        .work
                        .as_ref()
                        .filter(|w| w.result.request == callback.id)
                        .map(|w| w.result.action.clone())
                });
                let policy = action.map_or_else(Policy::default, |action| {
                    policy_from_list(list, action.as_str())
                });
                g_list_free_full(list, Some(g_object_unref));
                Completion::Policy(policy)
            }
            Step::Bus => {
                let raw = g_bus_get_finish(result, &mut error);
                if !raw.is_null() {
                    bus = Some(Object(raw));
                }
                Completion::Bus(bus.is_some())
            }
            Step::Account(uid) => {
                let reply = Variant::own(g_dbus_connection_call_finish(source, result, &mut error));
                Completion::Account(
                    reply
                        .as_ref()
                        .and_then(|reply| account_from_reply(reply, uid)),
                )
            }
            Step::Done => return,
        }
    };
    free_error(error);
    let Ok(mut state) = callback.state.try_borrow_mut() else {
        return;
    };
    if state
        .work
        .as_mut()
        .is_some_and(|work| work.complete(callback.id, callback.step, completion))
        && let Some(bus) = bus
    {
        state.bus = Some(bus);
    }
}

fn account_from_reply(reply: &Variant, uid: Identity) -> Option<Text> {
    if !reply.is("(a{sv})") {
        return None;
    }
    let properties = reply.child(0)?;
    if properties.count() > PROPERTY_LIMIT
        || properties.lookup("Uid")?.as_u64()? != u64::from(uid.0)
    {
        return None;
    }
    ["RealName", "UserName"].into_iter().find_map(|key| {
        let value = properties.lookup(key)?.as_string_within(LABEL_LIMIT)?;
        display_text(&value, LABEL_LIMIT)
    })
}

/// # Safety
/// list contains native owned action-description references until its caller frees the full list.
unsafe fn policy_from_list(list: *mut List, action: &str) -> Policy {
    // SAFETY: each element is a native action description in this transfer-full list.
    unsafe {
        scan_policy(list, |description| {
            policy_strings(
                action,
                polkit_action_description_get_action_id(description),
                polkit_action_description_get_description(description),
                polkit_action_description_get_vendor_name(description),
            )
        })
    }
}

/// # Safety
/// Non-null strings are immutable NUL-terminated native borrows, valid throughout this call.
unsafe fn policy_strings(
    action: &str,
    id: *const c_char,
    description: *const c_char,
    vendor: *const c_char,
) -> Option<Policy> {
    // SAFETY: bounded reads neither retain these native borrows nor copy unmatched policy text.
    unsafe {
        if bounded(id, 512, |id| id == action) != Some(true) {
            return None;
        }
        Some(Policy {
            description: bounded(description, POLICY_LIMIT, |text| {
                display_text(text, POLICY_LIMIT)
            })
            .flatten(),
            vendor: bounded(vendor, LABEL_LIMIT, |text| display_text(text, LABEL_LIMIT)).flatten(),
        })
    }
}

/// # Safety
/// Nodes are live native list entries; read must accept their non-null data pointers.
unsafe fn scan_policy(mut list: *mut List, mut read: impl FnMut(Ptr) -> Option<Policy>) -> Policy {
    for _ in 0..POLICY_SCAN_LIMIT {
        if list.is_null() {
            break;
        }
        // SAFETY: native list and its description are borrowed for this callback only.
        let description = unsafe { (*list).data };
        if !description.is_null()
            && let Some(policy) = read(description)
        {
            return policy;
        }
        list = unsafe { (*list).next };
    }
    Policy::default()
}

#[cfg(test)]
mod tests;
