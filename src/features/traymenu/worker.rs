use crate::platform::dbusmenu;
use crate::platform::system_bus::SystemBus;
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavigationRequest {
    pub generation: u64,
    pub parent: i32,
    pub trail: Vec<i32>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavigationResult {
    pub generation: u64,
    pub trail: Vec<i32>,
    pub entries: Result<Vec<dbusmenu::MenuEntry>, String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActivationRequest {
    pub id: i32,
    pub timestamp: u32,
}
/// One lifecycle word the application is owed: `opened` when a level is shown, `closed` when it
/// is left. Applications that build and free their menus on demand act on both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MenuEvent {
    pub id: i32,
    pub name: &'static str,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Accepted,
    Full,
    Disconnected,
}

const ACTIVATION_CAPACITY: usize = 4;
/// Deep enough for the bursts a user can produce — an escape run down a nested menu — without
/// letting a stuck bus accumulate an unbounded backlog of words nobody is waiting for.
const EVENT_CAPACITY: usize = 8;
struct Queues {
    navigation: Option<NavigationRequest>,
    activations: VecDeque<ActivationRequest>,
    events: VecDeque<MenuEvent>,
    stopping: bool,
}

pub(crate) struct NavigationWorker {
    state: Arc<(Mutex<Queues>, Condvar)>,
    results: Arc<Mutex<Option<NavigationResult>>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl NavigationWorker {
    pub(crate) fn new(service: String, menu: String) -> Result<Self, String> {
        let fd = unsafe { eventfd(0, 0x80000 | 0x800) };
        if fd < 0 {
            return Err(format!(
                "unable to create tray navigation eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let state = Arc::new((
            Mutex::new(Queues {
                navigation: None,
                activations: VecDeque::with_capacity(ACTIVATION_CAPACITY),
                events: VecDeque::with_capacity(EVENT_CAPACITY),
                stopping: false,
            }),
            Condvar::new(),
        ));
        let results = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("wayface-tray-menu".into())
            .spawn({
                let state = Arc::clone(&state);
                let results = Arc::clone(&results);
                let wake = Arc::clone(&wake);
                let cancelled = Arc::clone(&cancelled);
                move || run(state, results, wake, cancelled, service, menu)
            })
            .map_err(|e| format!("unable to start tray navigation worker: {e}"))?;
        Ok(Self {
            state,
            results,
            wake,
            cancelled,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, request: NavigationRequest) -> Admission {
        let (lock, notify) = &*self.state;
        let Ok(mut q) = lock.try_lock() else {
            // A contended admission is retryable; wake the event source for another flush.
            signal(self.fd());
            return Admission::Full;
        };
        if q.stopping {
            return Admission::Disconnected;
        }
        q.navigation = Some(request);
        notify.notify_one();
        Admission::Accepted
    }
    pub(crate) fn activate(&self, request: ActivationRequest) -> Admission {
        let (lock, notify) = &*self.state;
        let Ok(mut q) = lock.try_lock() else {
            // A contended admission is retryable; wake the event source for another flush.
            signal(self.fd());
            return Admission::Full;
        };
        if q.stopping {
            return Admission::Disconnected;
        }
        if q.activations.len() >= ACTIVATION_CAPACITY {
            return Admission::Full;
        }
        q.activations.push_back(request);
        notify.notify_one();
        Admission::Accepted
    }
    pub(crate) fn event(&self, event: MenuEvent) -> Admission {
        let (lock, notify) = &*self.state;
        let Ok(mut q) = lock.try_lock() else {
            // A contended admission is retryable; wake the event source for another flush.
            signal(self.fd());
            return Admission::Full;
        };
        if q.stopping {
            return Admission::Disconnected;
        }
        if q.events.len() >= EVENT_CAPACITY {
            return Admission::Full;
        }
        q.events.push_back(event);
        notify.notify_one();
        Admission::Accepted
    }
    pub(crate) fn drain(&self) -> Vec<NavigationResult> {
        consume(self.fd());
        self.results
            .try_lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .into_iter()
            .collect()
    }
    pub(crate) fn shutdown(&mut self) {
        if let Ok(mut q) = self.state.0.lock() {
            q.stopping = true;
            q.navigation = None;
            self.state.1.notify_one();
        }
        self.cancelled.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for NavigationWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// How long the worker sleeps between looks at its own main context.
///
/// The context is where the application's change announcements queue up, and nothing wakes this
/// thread for them — the eventfd belongs to the other direction. A bounded nap keeps a live
/// menu's updates arriving within a beat while costing ten empty wakes a second at worst, for a
/// process that exists only while a menu is on screen.
const CONTEXT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

fn run(
    state: Arc<(Mutex<Queues>, Condvar)>,
    results: Arc<Mutex<Option<NavigationResult>>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    service: String,
    menu: String,
) {
    // Declared before the bus on purpose: the bus unsubscribes on drop, and the subscriptions
    // point at both the context and the flag, so those two have to outlive it.
    let context = crate::platform::glib_context::GlibContext::new();
    let mut dirty = Box::new(false);
    let flag: *mut std::ffi::c_void = std::ptr::from_mut::<bool>(&mut dirty).cast();
    let mut bus = match context.as_ref() {
        Some(context) => context.with_thread_default(SystemBus::connect_session),
        None => SystemBus::connect_session(),
    };
    if let (Some(context), Some(bus)) = (context.as_ref(), bus.as_mut()) {
        // Subscribed under the context this thread iterates: a GDBus subscription delivers to
        // the thread-default context of the subscribing call, and outside the push that would
        // be the global default context nothing here ever dispatches.
        context.with_thread_default(|| dbusmenu::watch_updates(bus, &service, &menu, flag));
    }
    let bus = bus;
    // Whether the root has been asked to build itself this menu session. At most once: some
    // applications never answer the question there, and some rebuild their whole layout every
    // time it is asked — asking per open would trade one stall for a storm.
    let mut root_primed = false;
    // The level most recently served and what was last published for it, so an announcement can
    // be answered with a re-read of what is actually on screen — and stay silent when the
    // re-read says nothing changed, which is what tames an application that announces in storms.
    let mut current: Option<(i32, Vec<i32>, u64)> = None;
    let mut last_published: Option<Vec<dbusmenu::MenuEntry>> = None;
    let publish = |result: NavigationResult| {
        if !cancelled.load(Ordering::Acquire)
            && let Ok(mut slot) = results.lock()
        {
            *slot = Some(result);
            signal(wake.as_raw_fd());
        }
    };
    loop {
        let pulse = {
            let (lock, wait) = &*state;
            let mut q = lock.lock().unwrap();
            loop {
                if let Some(a) = q.activations.pop_front() {
                    break Pulse::Work(Work::Activation(a));
                }
                if let Some(e) = q.events.pop_front() {
                    break Pulse::Work(Work::Event(e));
                }
                if let Some(n) = q.navigation.take() {
                    break Pulse::Work(Work::Navigation(n));
                }
                if q.stopping {
                    break Pulse::Stop;
                }
                let (guard, waited) = wait.wait_timeout(q, CONTEXT_INTERVAL).unwrap();
                q = guard;
                if waited.timed_out() {
                    break Pulse::Idle;
                }
            }
        };
        let work = match pulse {
            Pulse::Stop => break,
            Pulse::Idle => {
                service_announcements(
                    context.as_ref(),
                    bus.as_ref(),
                    &mut dirty,
                    &service,
                    &menu,
                    &current,
                    &mut last_published,
                    &publish,
                );
                continue;
            }
            Pulse::Work(work) => work,
        };
        match work {
            Work::Activation(a) => {
                if let Some(bus) = bus.as_ref() {
                    dbusmenu::click(bus, &service, &menu, a.id, a.timestamp);
                }
                signal(wake.as_raw_fd());
            }
            Work::Event(e) => {
                if let Some(bus) = bus.as_ref() {
                    dbusmenu::menu_event(
                        bus,
                        &service,
                        &menu,
                        e.id,
                        e.name,
                        dbusmenu::event_timestamp(),
                    );
                }
            }
            Work::Navigation(r) => {
                let Some(bus) = bus.as_ref() else {
                    publish(NavigationResult {
                        generation: r.generation,
                        trail: r.trail,
                        entries: Err("session bus unavailable".to_owned()),
                    });
                    continue;
                };
                current = Some((r.parent, r.trail.clone(), r.generation));
                if r.parent == dbusmenu::ROOT {
                    // The root is read first, unconditionally: an application that stalls on the
                    // question must not stall the menu. It is asked to build itself once per
                    // session, and re-read after answering in case the answer changed anything.
                    let first = dbusmenu::entries(bus, &service, &menu, r.parent);
                    publish(NavigationResult {
                        generation: r.generation,
                        trail: r.trail.clone(),
                        entries: Ok(first.clone()),
                    });
                    last_published = Some(first.clone());
                    if !root_primed {
                        root_primed = true;
                        dbusmenu::about_to_show(bus, &service, &menu, r.parent);
                        let second = dbusmenu::entries(bus, &service, &menu, r.parent);
                        // Published only when it differs: an identical second read would only
                        // reset whatever the user has already highlighted.
                        if second != first {
                            publish(NavigationResult {
                                generation: r.generation,
                                trail: r.trail,
                                entries: Ok(second.clone()),
                            });
                            last_published = Some(second);
                        }
                    }
                } else {
                    // A submenu is asked first and read after, whatever the ask answered: an
                    // application that builds a level on demand builds the one asked about,
                    // and one that refuses the question may still have published the level.
                    dbusmenu::about_to_show(bus, &service, &menu, r.parent);
                    let entries = dbusmenu::entries(bus, &service, &menu, r.parent);
                    publish(NavigationResult {
                        generation: r.generation,
                        trail: r.trail,
                        entries: Ok(entries.clone()),
                    });
                    last_published = Some(entries);
                }
            }
        }
        // Serviced after every piece of work as well as on the idle beat, so a busy stretch
        // cannot starve the announcements the application made while it was being served.
        service_announcements(
            context.as_ref(),
            bus.as_ref(),
            &mut dirty,
            &service,
            &menu,
            &current,
            &mut last_published,
            &publish,
        );
    }
    // The application is told the menu closed however the overlay went away — dismissed, pressed,
    // or torn down — because one that waits for this to free an on-demand menu never otherwise
    // learns the shell stopped looking at it.
    if let Some(bus) = bus.as_ref() {
        dbusmenu::menu_event(
            bus,
            &service,
            &menu,
            dbusmenu::ROOT,
            "closed",
            dbusmenu::event_timestamp(),
        );
    }
}
enum Work {
    Navigation(NavigationRequest),
    Activation(ActivationRequest),
    Event(MenuEvent),
}
/// One turn of the worker's own loop: something to do, a quiet beat, or the end.
enum Pulse {
    Work(Work),
    Idle,
    Stop,
}

/// Dispatches the context and answers a change announcement with a re-read of the level on
/// screen, publishing only when the re-read actually differs from what was last shown.
///
/// The generation riding along is the one the level was served under, which is what lets the
/// runtime drop the update unread if the user has navigated since the announcement.
#[allow(clippy::too_many_arguments)]
fn service_announcements(
    context: Option<&crate::platform::glib_context::GlibContext>,
    bus: Option<&SystemBus>,
    dirty: &mut bool,
    service: &str,
    menu: &str,
    current: &Option<(i32, Vec<i32>, u64)>,
    last_published: &mut Option<Vec<dbusmenu::MenuEntry>>,
    publish: &impl Fn(NavigationResult),
) {
    let Some(context) = context else {
        return;
    };
    context.iterate();
    if !*dirty {
        return;
    }
    *dirty = false;
    let (Some(bus), Some((parent, trail, generation))) = (bus, current.as_ref()) else {
        return;
    };
    // The same order a navigation uses: a submenu is asked to rebuild before it is re-read,
    // the root never is — it announced the change itself, and asking it back is what sets off
    // the applications that answer every ask with another announcement.
    if *parent != dbusmenu::ROOT {
        dbusmenu::about_to_show(bus, service, menu, *parent);
    }
    let fresh = dbusmenu::entries(bus, service, menu, *parent);
    if last_published.as_ref() == Some(&fresh) {
        return;
    }
    publish(NavigationResult {
        generation: *generation,
        trail: trail.clone(),
        entries: Ok(fresh.clone()),
    });
    *last_published = Some(fresh);
}
fn signal(fd: RawFd) {
    let value = 1u64;
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    while unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } == 8 {}
}
unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
}
