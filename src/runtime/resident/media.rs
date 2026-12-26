use super::ResidentRuntime;
use crate::features::bar::model::ModuleId;
use crate::features::bar::modules;
use crate::features::media::{Button, NowPlaying};
use crate::platform::media_ipc::Host;
use crate::platform::mpris::{self, Command, Worker};
use crate::platform::system_bus::SystemBus;
use crate::platform::timer::{POLLIN, PollFd};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

// Coalesce bursts without postponing the final read indefinitely. User commands
// bypass this limit, and an idle player has no deadline at all.
const REFRESH_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct Media {
    host: Option<Host>,
    worker: Option<Worker>,
    dirty: Box<std::cell::RefCell<mpris::Changes>>,
    next_refresh: Option<Instant>,
    queue: VecDeque<Command>,
    pub(super) state: Option<NowPlaying>,
}

impl Media {
    pub(super) fn start(&mut self) {
        self.host = Host::start();
        if self.host.is_none() {
            crate::platform::log::line(
                crate::platform::log::Level::Error,
                "media.ipc",
                "unable to bind media panel socket; Control Center media card disabled",
            );
        }
        self.worker = Worker::start();
        if self.worker.is_none() {
            crate::platform::log::line(
                crate::platform::log::Level::Error,
                "media.worker",
                "unable to start MPRIS worker; media controls disabled",
            );
        }
    }

    pub(super) fn watch(&mut self, bus: &mut SystemBus) {
        if self.worker.is_some() {
            // SAFETY: ResidentRuntime drops session_bus before this boxed
            // cell. Only the callbacks access it during GLib dispatch.
            unsafe { mpris::watch(bus, &self.dirty) };
            self.next_refresh = None;
            self.dirty.borrow_mut().discover = true;
            self.submit();
        }
    }

    pub(super) fn prepare(&self, fds: &mut Vec<PollFd>) -> [Option<usize>; 2] {
        [
            self.worker.as_ref().map(Worker::fd),
            self.host.as_ref().map(Host::fd),
        ]
        .map(|fd| {
            fd.map(|fd| {
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
                fds.len() - 1
            })
        })
    }

    pub(super) fn press(&mut self, button: Button) {
        if let Some(state) = &self.state {
            self.enqueue(Command {
                generation: state.generation,
                button,
                fraction: 0.0,
            });
        }
    }

    fn enqueue(&mut self, command: Command) {
        if self.queue.len() < 8
            && self.state.as_ref().is_some_and(|s| {
                s.generation == command.generation && s.controls.allows(command.button)
            })
        {
            self.queue.push_back(command);
        }
    }

    fn refresh_delay(&self, now: Instant) -> Duration {
        self.next_refresh
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        if !self.dirty.borrow().pending() || self.worker.as_ref().is_none_or(|w| w.busy) {
            return None;
        }
        // The poll timeout is truncated to milliseconds; avoid a sub-ms spin.
        Some(self.refresh_delay(now).max(Duration::from_millis(1)))
    }

    fn submit(&mut self) {
        if self.queue.is_empty() && !self.dirty.borrow().pending() {
            return;
        }
        let now = Instant::now();
        if self.queue.is_empty() && !self.refresh_delay(now).is_zero() {
            return;
        }
        if let Some(worker) = &mut self.worker
            && !worker.busy
        {
            self.next_refresh = Some(now + REFRESH_INTERVAL);
            worker.submit(self.queue.pop_front(), self.dirty.take());
        }
    }
}

impl ResidentRuntime {
    pub(super) fn refresh_media(&mut self, indices: [Option<usize>; 2], fds: &[PollFd]) {
        let [updated, requested] = indices.map(|i| i.is_some_and(|i| fds[i].revents & POLLIN != 0));
        if requested
            && let Some(host) = &mut self.media.host
            && let Some(cmd) = host.receive(self.media.state.as_ref())
        {
            self.media.enqueue(cmd);
        }
        let result = updated
            .then(|| self.media.worker.as_mut()?.drain())
            .flatten();
        let connected = self.session_bus.is_some();
        if !connected {
            self.media.queue.clear();
            self.media.dirty.take();
        }
        if result.is_some() || (!connected && self.media.state.is_some()) {
            let state = result.flatten().filter(|_| connected);
            self.apply_media(state);
        }
        if connected {
            self.media.submit();
        }
    }

    fn apply_media(&mut self, state: Option<NowPlaying>) {
        // Don't retransmit artwork and repaint the panel for a property
        // (e.g. player volume) that neither of our views displays.
        match (&self.media.state, &state) {
            (None, None) => return,
            (Some(old), Some(new)) if old.matches_projection(new) => return,
            _ => {}
        }
        let before = self.media.state.take();
        if let Some(host) = &mut self.media.host {
            host.publish(state.as_ref());
        }
        let mode = self.bar_config.media_mode;
        let changed = self.bar_config.shows(ModuleId::Media)
            && (before.as_ref().map(|s| modules::media(s, mode))
                != state.as_ref().map(|s| modules::media(s, mode))
                || before.as_ref().map(|s| s.generation) != state.as_ref().map(|s| s.generation));
        self.media.state = state;
        if changed {
            self.bars.mark_all_dirty();
            self.try_render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_burst_leaves_one_deadline_only_while_a_read_is_owed() {
        let now = Instant::now();
        let mut media = Media {
            worker: Some(Worker::start().unwrap()),
            next_refresh: Some(now + REFRESH_INTERVAL),
            ..Media::default()
        };
        assert_eq!(media.remaining(now), None);
        media.dirty.borrow_mut().discover = true;
        assert_eq!(media.remaining(now), Some(REFRESH_INTERVAL));
        let later = now + Duration::from_millis(90);
        media.dirty.borrow_mut().discover = true;
        assert_eq!(media.remaining(later), Some(Duration::from_millis(30)));
        assert!(media.refresh_delay(now + REFRESH_INTERVAL).is_zero());
        media.worker.as_mut().unwrap().busy = true;
        assert_eq!(media.remaining(later), None, "the worker wakes the loop");
    }
}
