//! Controlled wire peer, not a compositor: checks input regions and controls frame feedback.
//! Uses real libwayland client proxies without a GPU, global session, or server-library ABI.
use super::*;
use crate::platform::timer::{POLLIN, PollFd, poll};
use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub(crate) struct FramePeer {
    pub(crate) surface: *mut wl_surface,
    pub(crate) compositor: *mut wl_compositor,
    display: *mut wl_display,
    registry: *mut wl_registry,
    server: UnixStream,
    compositor_id: u32,
    surface_id: u32,
    pub(crate) commits: usize,
    pub(crate) requests: usize,
    pub(crate) pending: Vec<u32>,
}

impl FramePeer {
    pub(crate) fn new() -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        server
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        // SAFETY: transferred socket belongs to libwayland; all proxies are owned below.
        let (display, registry, compositor, surface) = unsafe {
            let display = wl_display_connect_to_fd(client.into_raw_fd());
            assert!(!display.is_null());
            let registry = display_get_registry(display);
            let compositor = registry_bind(
                registry,
                1,
                c"wl_compositor".as_ptr(),
                4,
                &raw const wl_compositor_interface,
            )
            .cast();
            let surface = compositor_create_surface(compositor);
            assert!(!surface.is_null());
            assert!(wl_display_flush(display) >= 0);
            (display, registry, compositor, surface)
        };
        let mut peer = Self {
            surface,
            display,
            registry,
            compositor,
            server,
            compositor_id: 0,
            surface_id: 0,
            commits: 0,
            requests: 0,
            pending: Vec::new(),
        };
        // Core XML: display.get_registry(new_id), registry.bind(..., new_id),
        // compositor.create_surface(new_id). The peer supplies a known compositor global.
        let (_, op, registry) = peer.message();
        assert_eq!(op, 1);
        let registry_id = registry[0];
        let (object, op, bind) = peer.message();
        assert_eq!((object, op), (registry_id, 0));
        peer.compositor_id = *bind.last().unwrap();
        let (object, op, surface) = peer.message();
        assert_eq!((object, op), (peer.compositor_id, 0));
        peer.surface_id = surface[0];
        peer
    }

    fn message(&mut self) -> (u32, u16, Vec<u32>) {
        let mut header = [0_u8; 8];
        self.server.read_exact(&mut header).unwrap();
        let object = u32::from_ne_bytes(header[..4].try_into().unwrap());
        let word = u32::from_ne_bytes(header[4..].try_into().unwrap());
        let length = (word >> 16) as usize;
        assert!((8..=4096).contains(&length) && length.is_multiple_of(4));
        let mut bytes = vec![0; length - 8];
        self.server.read_exact(&mut bytes).unwrap();
        (
            object,
            word as u16,
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_ne_bytes(*word))
                .collect(),
        )
    }

    /// Core XML: create_region, add each rectangle, set_input_region, then destroy that same ID.
    /// A local proxy drop alone would leave the region on the server until disconnect.
    pub(crate) fn read_input_region(&mut self) -> Vec<[i32; 4]> {
        // SAFETY: the peer owns the live display throughout the test.
        assert!(unsafe { wl_display_flush(self.display) } >= 0);
        let (object, opcode, id) = self.message();
        assert_eq!((object, opcode), (self.compositor_id, 1));
        let [region] = id[..] else {
            panic!("expected one new wl_region ID");
        };
        let mut rects = Vec::new();
        loop {
            let (object, opcode, args) = self.message();
            if object == self.surface_id {
                assert_eq!((opcode, args), (5, vec![region]));
                break;
            }
            assert_eq!((object, opcode), (region, 1));
            let rect: [u32; 4] = args.try_into().unwrap();
            rects.push(rect.map(|value| value as i32));
        }
        assert_eq!(
            self.message(),
            (region, 0, vec![]),
            "expected wl_region.destroy"
        );
        rects
    }

    /// A sync barrier bounds collection; no sleeps or socket-idle heuristics decide the count.
    pub(crate) fn collect(&mut self) {
        // SAFETY: connection is live. The barrier is only a request delimiter, never dispatched.
        let barrier = unsafe { display_sync(self.display) };
        assert!(!barrier.is_null());
        // SAFETY: display remains owned by this fixture throughout collection.
        assert!(unsafe { wl_display_flush(self.display) } >= 0);
        loop {
            let (object, opcode, args) = self.message();
            if object == 1 && opcode == 0 {
                // Complete the sync and release its server-side ID, even though its client proxy
                // is locally retired. This also exercises libwayland's deleted-proxy handling.
                self.done(args[0]);
                break;
            }
            assert_eq!(object, self.surface_id);
            match opcode {
                3 => {
                    self.pending.push(args[0]);
                    self.requests += 1;
                }
                6 => self.commits += 1,
                _ => panic!("unexpected surface request {opcode}"),
            }
        }
        // SAFETY: barrier is the live proxy created above; done has not been dispatched.
        unsafe { proxy_destroy(barrier.cast()) };
        self.dispatch();
    }

    fn done(&mut self, id: u32) {
        // wl_callback.done(uint), then wl_display.delete_id(uint), verified against core XML.
        for (object, opcode, value) in [(id, 0, 0), (1, 1, id)] {
            self.server.write_all(&object.to_ne_bytes()).unwrap();
            self.server
                .write_all(&((12_u32 << 16) | opcode).to_ne_bytes())
                .unwrap();
            self.server.write_all(&value.to_ne_bytes()).unwrap();
        }
    }

    pub(crate) fn reveal(&mut self) {
        for id in std::mem::take(&mut self.pending) {
            self.done(id);
        }
        self.dispatch();
    }

    fn dispatch(&self) {
        // SAFETY: this test is the only reader/dispatcher on the live display. Poll is bounded.
        unsafe {
            while wl_display_prepare_read(self.display) != 0 {
                assert!(wl_display_dispatch_pending(self.display) >= 0);
            }
            let mut fd = PollFd {
                fd: wl_display_get_fd(self.display),
                events: POLLIN,
                revents: 0,
            };
            if poll(&mut fd, 1, 2000) != 1 {
                wl_display_cancel_read(self.display);
                panic!("controlled peer did not deliver done");
            }
            assert_eq!(wl_display_read_events(self.display), 0);
            assert!(wl_display_dispatch_pending(self.display) >= 0);
        }
    }
}

impl Drop for FramePeer {
    fn drop(&mut self) {
        // SAFETY: fixture owns these proxies; caller must retire its callback before peer drop.
        unsafe {
            surface_destroy(self.surface);
            proxy_destroy(self.compositor.cast());
            proxy_destroy(self.registry.cast());
            wl_display_disconnect(self.display);
        }
    }
}
