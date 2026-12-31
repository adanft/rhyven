//! The drives of this machine, mounted or not: what there is, mounting one, and letting one go.
//!
//! GIO's volume monitor answers for all of it, as it does for Nautilus, Thunar and PCManFM. Behind it
//! is udisks where gvfs is installed, and the plain mount table where it is not, so there is always
//! an answer and sometimes a shorter one.
//!
//! The monitor speaks only through GLib's default main context, which nothing else here turns, and
//! any question to it may wait for a disk to wake. So it lives on a thread of its own that owns that
//! context. The window hands over requests and collects what came of them.

use super::wake::WakeChannel;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_ulong, c_void};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread;

/// `GIOErrorEnum`, the few that mean something here.
const PERMISSION_DENIED: c_int = 14;
const BUSY: c_int = 26;
const FAILED_HANDLED: c_int = 30;

/// Every signal after which the list may be another one.
const CHANGES: [&CStr; 7] = [
    c"mount-added",
    c"mount-removed",
    c"mount-changed",
    c"volume-added",
    c"volume-removed",
    c"volume-changed",
    c"drive-changed",
];

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

#[repr(C)]
struct GList {
    data: *mut c_void,
    next: *mut GList,
    previous: *mut GList,
}

type AsyncReady = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);
type AsyncStart = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *mut c_void,
    *mut c_void,
    Option<AsyncReady>,
    *mut c_void,
);
type AsyncFinish = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut GError) -> c_int;

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_volume_monitor_get() -> *mut c_void;
    fn g_volume_monitor_get_volumes(monitor: *mut c_void) -> *mut GList;
    fn g_volume_monitor_get_mounts(monitor: *mut c_void) -> *mut GList;
    fn g_volume_get_name(volume: *mut c_void) -> *mut c_char;
    fn g_volume_get_identifier(volume: *mut c_void, kind: *const c_char) -> *mut c_char;
    fn g_volume_get_mount(volume: *mut c_void) -> *mut c_void;
    fn g_volume_can_mount(volume: *mut c_void) -> c_int;
    fn g_volume_mount(
        volume: *mut c_void,
        flags: c_int,
        operation: *mut c_void,
        cancellable: *mut c_void,
        ready: Option<AsyncReady>,
        data: *mut c_void,
    );
    fn g_volume_mount_finish(
        volume: *mut c_void,
        result: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_mount_get_name(mount: *mut c_void) -> *mut c_char;
    fn g_mount_get_root(mount: *mut c_void) -> *mut c_void;
    fn g_mount_get_volume(mount: *mut c_void) -> *mut c_void;
    fn g_mount_is_shadowed(mount: *mut c_void) -> c_int;
    fn g_mount_can_eject(mount: *mut c_void) -> c_int;
    fn g_mount_can_unmount(mount: *mut c_void) -> c_int;
    fn g_mount_eject_with_operation(
        mount: *mut c_void,
        flags: c_int,
        operation: *mut c_void,
        cancellable: *mut c_void,
        ready: Option<AsyncReady>,
        data: *mut c_void,
    );
    fn g_mount_eject_with_operation_finish(
        mount: *mut c_void,
        result: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_mount_unmount_with_operation(
        mount: *mut c_void,
        flags: c_int,
        operation: *mut c_void,
        cancellable: *mut c_void,
        ready: Option<AsyncReady>,
        data: *mut c_void,
    );
    fn g_mount_unmount_with_operation_finish(
        mount: *mut c_void,
        result: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_mount_operation_new() -> *mut c_void;
    fn g_file_get_path(file: *mut c_void) -> *mut c_char;
    fn g_io_error_quark() -> u32;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_main_context_iteration(context: *mut c_void, may_block: c_int) -> c_int;
    fn g_main_context_wakeup(context: *mut c_void);
    fn g_list_free(list: *mut GList);
    fn g_error_free(error: *mut GError);
    fn g_free(memory: *mut c_void);
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
    fn g_signal_connect_data(
        instance: *mut c_void,
        signal: *const c_char,
        handler: *mut c_void,
        data: *mut c_void,
        destroy: *mut c_void,
        flags: c_int,
    ) -> c_ulong;
    fn g_signal_handler_disconnect(instance: *mut c_void, handler: c_ulong);
}

/// Names a drive for as long as it is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DriveId(usize);

impl DriveId {
    #[cfg(test)]
    pub(crate) const fn for_test(id: usize) -> Self {
        Self(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Drive {
    pub(crate) id: DriveId,
    pub(crate) name: String,
    /// Where it is, once it is mounted.
    pub(crate) mounted: Option<PathBuf>,
    /// Whether it can be let go from here.
    pub(crate) ejectable: bool,
}

/// Why a drive was not mounted or let go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DriveError {
    /// Something still has a file on it open.
    Busy,
    Denied,
    /// Anything rarer, in the system's own words.
    Other(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DrivesUpdate {
    Listed(Vec<Drive>),
    Mounted {
        id: DriveId,
        path: PathBuf,
    },
    /// What was asked of it is over, with nothing to say unless it failed.
    Settled {
        id: DriveId,
        failure: Option<(String, DriveError)>,
    },
}

#[derive(Debug, Clone, Copy)]
enum Request {
    Mount(DriveId),
    Eject(DriveId),
}

#[derive(Default)]
struct State {
    requests: VecDeque<Request>,
    listed: Option<Vec<Drive>>,
    updates: Vec<DrivesUpdate>,
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: WakeChannel,
}

impl Shared {
    fn tell(&self, change: impl FnOnce(&mut State)) {
        if let Ok(mut state) = self.state.lock() {
            change(&mut state);
            self.wake.signal();
        }
    }
}

/// Owns the thread the monitor lives on. It never touches Wayland, UI or renderer state.
pub(crate) struct DrivesWorker {
    shared: Arc<Shared>,
}

impl DrivesWorker {
    pub(crate) fn start() -> Result<Self, String> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            wake: WakeChannel::new().map_err(|error| format!("drives {error}"))?,
        });
        // A test build has no drives: it runs in its developer's own session, and theirs are not to
        // be mounted or let go by a test.
        if !cfg!(test) {
            let worker = Arc::clone(&shared);
            thread::Builder::new()
                .name("rhyven-drives".into())
                .spawn(move || run(&worker))
                .map_err(|error| format!("unable to start watching drives: {error}"))?;
        }
        Ok(Self { shared })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.shared.wake.as_raw_fd()
    }

    pub(crate) fn mount(&self, id: DriveId) {
        self.ask(|state| state.requests.push_back(Request::Mount(id)));
    }

    /// Unmounts it once everything is written to it, and powers it down where it can be.
    pub(crate) fn eject(&self, id: DriveId) {
        self.ask(|state| state.requests.push_back(Request::Eject(id)));
    }

    pub(crate) fn drain(&self) -> Vec<DrivesUpdate> {
        self.shared.wake.drain();
        let Ok(mut state) = self.shared.state.lock() else {
            return Vec::new();
        };
        let listed = state.listed.take().map(DrivesUpdate::Listed);
        // What was mounted comes after the list that has it.
        listed.into_iter().chain(state.updates.drain(..)).collect()
    }

    fn ask(&self, change: impl FnOnce(&mut State)) {
        if let Ok(mut state) = self.shared.state.lock() {
            change(&mut state);
        }
        // SAFETY: null is the default context, and waking it is allowed from any thread.
        unsafe { g_main_context_wakeup(ptr::null_mut()) };
    }
}

impl Drop for DrivesWorker {
    /// Not joined: a disk that does not answer must not keep the window open.
    fn drop(&mut self) {
        self.ask(|state| state.stopped = true);
    }
}

/// An owned reference to a GObject.
struct Object(*mut c_void);

impl Object {
    /// # Safety
    /// `raw` must be null or a reference this caller owns.
    unsafe fn own(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    fn share(&self) -> Self {
        // SAFETY: the object is alive for as long as this reference is.
        Self(unsafe { g_object_ref(self.0) })
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: the reference is owned and released once.
        unsafe { g_object_unref(self.0) };
    }
}

/// A listed drive with what it is made of.
struct Held {
    drive: Drive,
    volume: Option<Object>,
    mount: Option<Object>,
}

fn run(shared: &Arc<Shared>) {
    // SAFETY: the monitor is owned here, and this thread is the only one that turns the default
    // context, which is where every one of its signals and answers is delivered.
    let Some(monitor) = (unsafe { Object::own(g_volume_monitor_get()) }) else {
        return;
    };
    let changed = Cell::new(true);
    // SAFETY: `changed` outlives the connections, which are undone below, and the handler has the
    // shape all of these signals share: the monitor, the thing that changed, and the data.
    let handlers = CHANGES.map(|signal| unsafe {
        g_signal_connect_data(
            monitor.0,
            signal.as_ptr(),
            on_change as *mut c_void,
            (&raw const changed).cast_mut().cast(),
            ptr::null_mut(),
            0,
        )
    });
    let mut held: Vec<Held> = Vec::new();
    loop {
        if changed.take() {
            held = list(&monitor);
            let drives = held.iter().map(|held| held.drive.clone()).collect();
            shared.tell(|state| state.listed = Some(drives));
        }
        let requests = match shared.state.lock() {
            Ok(state) if state.stopped => break,
            Ok(mut state) => std::mem::take(&mut state.requests),
            Err(_) => break,
        };
        for request in requests {
            perform(request, &held, shared);
        }
        // SAFETY: null is the default context. A request wakes it, so blocking loses none.
        unsafe { g_main_context_iteration(ptr::null_mut(), 1) };
    }
    for handler in handlers {
        // SAFETY: each was connected above to this monitor.
        unsafe { g_signal_handler_disconnect(monitor.0, handler) };
    }
}

unsafe extern "C" fn on_change(_: *mut c_void, _: *mut c_void, changed: *mut c_void) {
    // SAFETY: points at the cell in `run`, on whose thread this is called.
    unsafe { &*changed.cast::<Cell<bool>>() }.set(true);
}

/// Every volume that is mounted or could be, and every mount that belongs to none.
fn list(monitor: &Object) -> Vec<Held> {
    // SAFETY: the monitor is alive, and both calls hand over a list of owned references.
    let (volumes, mounts) = unsafe {
        (
            objects(g_volume_monitor_get_volumes(monitor.0)),
            objects(g_volume_monitor_get_mounts(monitor.0)),
        )
    };
    let of_volumes = volumes.into_iter().filter_map(|volume| {
        // SAFETY: the volume is alive; the strings and the mount are owned by this caller.
        unsafe {
            let class = text(g_volume_get_identifier(volume.0, c"class".as_ptr()));
            if class.as_deref() == Some("network") {
                return None;
            }
            let mount = Object::own(g_volume_get_mount(volume.0));
            let mounted = mount.as_ref().and_then(root_of);
            if mounted.is_none() && (mount.is_some() || g_volume_can_mount(volume.0) == 0) {
                return None;
            }
            let name = text(g_volume_get_name(volume.0))?;
            Some(hold(name, mounted, Some(volume), mount))
        }
    });
    let of_mounts = mounts.into_iter().filter_map(|mount| {
        // SAFETY: as above.
        unsafe {
            if g_mount_is_shadowed(mount.0) != 0
                || Object::own(g_mount_get_volume(mount.0)).is_some()
            {
                return None;
            }
            let mounted = root_of(&mount)?;
            let name = text(g_mount_get_name(mount.0))?;
            Some(hold(name, Some(mounted), None, Some(mount)))
        }
    });
    of_volumes.chain(of_mounts).collect()
}

fn hold(
    name: String,
    mounted: Option<PathBuf>,
    volume: Option<Object>,
    mount: Option<Object>,
) -> Held {
    // SAFETY: the mount is alive for the length of both questions.
    let ejectable = mount.as_ref().is_some_and(
        |mount| unsafe { g_mount_can_eject(mount.0) | g_mount_can_unmount(mount.0) } != 0,
    );
    // An address is taken by nothing else while a reference to it is held, which is while it is
    // listed.
    let id = volume
        .as_ref()
        .or(mount.as_ref())
        .map_or(0, |object| object.0 as usize);
    Held {
        drive: Drive {
            id: DriveId(id),
            name,
            mounted,
            ejectable,
        },
        volume,
        mount,
    }
}

/// Where a mount is in the file system, through gvfs's own if it has no place there itself.
fn root_of(mount: &Object) -> Option<PathBuf> {
    // SAFETY: the mount is alive; the file is owned here and the path copied and freed.
    unsafe {
        let root = Object::own(g_mount_get_root(mount.0))?;
        let path = g_file_get_path(root.0);
        if path.is_null() {
            return None;
        }
        let copied = PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
        g_free(path.cast());
        Some(copied)
    }
}

/// # Safety
/// `list` must be a list this caller owns, of references it owns.
unsafe fn objects(list: *mut GList) -> Vec<Object> {
    let mut objects = Vec::new();
    let mut next = list;
    // SAFETY: a GList is linked through live nodes up to a null, and is freed only after the walk.
    unsafe {
        while !next.is_null() {
            objects.extend(Object::own((*next).data));
            next = (*next).next;
        }
        g_list_free(list);
    }
    objects
}

/// # Safety
/// `owned` must be null or a string this caller owns.
unsafe fn text(owned: *mut c_char) -> Option<String> {
    if owned.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated string, copied before it is freed once.
    unsafe {
        let copied = CStr::from_ptr(owned).to_string_lossy().into_owned();
        g_free(owned.cast());
        Some(copied)
    }
}

/// What was asked of a drive, on its way through GIO and back.
struct Errand {
    shared: Arc<Shared>,
    id: DriveId,
    name: String,
    finish: AsyncFinish,
    /// Kept to ask where it was mounted.
    volume: Option<Object>,
}

fn perform(request: Request, held: &[Held], shared: &Arc<Shared>) {
    let (Request::Mount(id) | Request::Eject(id)) = request;
    let found = held.iter().find(|held| held.drive.id == id);
    let work = found.and_then(|held| {
        let (object, start, finish, volume): (_, AsyncStart, AsyncFinish, _) = match request {
            Request::Mount(_) => {
                let volume = held.volume.as_ref()?;
                (
                    volume,
                    g_volume_mount,
                    g_volume_mount_finish,
                    Some(volume.share()),
                )
            }
            Request::Eject(_) => {
                let mount = held.mount.as_ref()?;
                // SAFETY: the mount is alive while it is held.
                if unsafe { g_mount_can_eject(mount.0) } != 0 {
                    (
                        mount,
                        g_mount_eject_with_operation,
                        g_mount_eject_with_operation_finish,
                        None,
                    )
                } else {
                    (
                        mount,
                        g_mount_unmount_with_operation,
                        g_mount_unmount_with_operation_finish,
                        None,
                    )
                }
            }
        };
        Some((held.drive.name.clone(), object, start, finish, volume))
    });
    let Some((name, object, start, finish, volume)) = work else {
        // Gone since it was drawn, and the list that says so is on its way.
        shared.tell(|state| {
            state
                .updates
                .push(DrivesUpdate::Settled { id, failure: None })
        });
        return;
    };
    let errand = Box::new(Errand {
        shared: Arc::clone(shared),
        id,
        name,
        finish,
        volume,
    });
    // SAFETY: GIO holds the object and the operation while it works, calls `on_done` exactly once on
    // this thread, and hands the errand back to it. An operation nobody answers for declines to give
    // a password, and allows the system to ask for an administrator's.
    unsafe {
        let operation = g_mount_operation_new();
        start(
            object.0,
            0,
            operation,
            ptr::null_mut(),
            Some(on_done),
            Box::into_raw(errand).cast(),
        );
        g_object_unref(operation);
    }
}

unsafe extern "C" fn on_done(object: *mut c_void, result: *mut c_void, data: *mut c_void) {
    // SAFETY: `data` is the errand `perform` leaked for this one call.
    let errand = unsafe { Box::from_raw(data.cast::<Errand>()) };
    let mut error = ptr::null_mut();
    // SAFETY: the finish belongs to the start this answers, and an error it sets is owned here.
    let failure = unsafe {
        if (errand.finish)(object, result, &mut error) != 0 {
            None
        } else {
            failure(error)
        }
    };
    let failed = failure.is_some();
    let path = errand
        .volume
        .as_ref()
        .filter(|_| !failed)
        // SAFETY: the volume is alive while the errand is, and the mount is owned here.
        .and_then(|volume| unsafe { Object::own(g_volume_get_mount(volume.0)) })
        .and_then(|mount| root_of(&mount));
    let Errand {
        shared, id, name, ..
    } = *errand;
    shared.tell(|state| {
        state.updates.push(DrivesUpdate::Settled {
            id,
            failure: failure.map(|error| (name, error)),
        });
        if let Some(path) = path {
            state.updates.push(DrivesUpdate::Mounted { id, path });
        }
    });
}

/// Reads and frees an error GIO set. None when somebody has already been told.
///
/// # Safety
/// `error` must be null or an error this caller owns and does not use again.
unsafe fn failure(error: *mut GError) -> Option<DriveError> {
    if error.is_null() {
        return Some(DriveError::Other(String::new()));
    }
    // SAFETY: the caller hands over a live, owned error.
    unsafe {
        let ours = (*error).domain == g_io_error_quark();
        let code = (*error).code;
        let message = if (*error).message.is_null() {
            CString::default()
        } else {
            CStr::from_ptr((*error).message).to_owned()
        };
        g_error_free(error);
        match code {
            FAILED_HANDLED if ours => None,
            BUSY if ours => Some(DriveError::Busy),
            PERMISSION_DENIED if ours => Some(DriveError::Denied),
            _ => Some(DriveError::Other(message.to_string_lossy().into_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_mounted_is_told_after_the_list_that_has_it() {
        let worker = DrivesWorker::start().unwrap();
        let (id, path) = (DriveId(1), PathBuf::from("/run/media/me/USB"));
        let mounted = || DrivesUpdate::Mounted {
            id,
            path: path.clone(),
        };
        worker.shared.tell(|state| state.updates.push(mounted()));
        worker.shared.tell(|state| state.listed = Some(Vec::new()));
        worker.shared.tell(|state| state.listed = Some(Vec::new()));
        assert_eq!(
            worker.drain(),
            [DrivesUpdate::Listed(Vec::new()), mounted()]
        );
        assert!(worker.drain().is_empty());
    }
}
