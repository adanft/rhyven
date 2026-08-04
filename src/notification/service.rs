use super::dbus::{DbusRequest, NotificationDbus};
use super::model::{CloseReason, LifecycleToken};
use super::state::{NotificationEffect, NotificationState};
use crate::platform::timer::TimerFd;
use std::time::{Duration, Instant};

pub(crate) fn run() -> Result<(), String> {
    let mut service = NotificationService::new()?;
    service.run()
}

struct NotificationService {
    state: NotificationState,
    dbus: NotificationDbus,
    timer: TimerFd,
    started: Instant,
}

impl NotificationService {
    fn new() -> Result<Self, String> {
        Ok(Self {
            state: NotificationState::default(),
            dbus: NotificationDbus::new()?,
            timer: TimerFd::new()?,
            started: Instant::now(),
        })
    }

    fn run(&mut self) -> Result<(), String> {
        loop {
            let timer_ready = self.dbus.wait(&self.timer)?;
            self.reduce_mailbox()?;
            if timer_ready {
                self.expire_due()?;
            }
            self.rearm_expiry()?;
        }
    }

    fn reduce_mailbox(&mut self) -> Result<(), String> {
        for request in self.dbus.take_requests() {
            match request {
                DbusRequest::Notify {
                    invocation,
                    request,
                } => {
                    let outcome = self.state.receive(request, self.now());
                    let Some(lifecycle) = outcome.accepted else {
                        self.dbus.return_error(
                            invocation,
                            c"org.freedesktop.DBus.Error.Failed",
                            c"",
                        );
                        continue;
                    };
                    self.dbus
                        .return_notification_id(invocation, lifecycle.id.get());
                    self.emit_effects(outcome.effects)?;
                }
                DbusRequest::Close { invocation, id } => {
                    let Some(lifecycle) = self.lifecycle_for(id) else {
                        // Freedesktop Notifications 1.3 requires an empty error for unknown IDs.
                        self.dbus.return_error(
                            invocation,
                            c"org.freedesktop.DBus.Error.Failed",
                            c"",
                        );
                        continue;
                    };
                    let outcome = self
                        .state
                        .close(lifecycle, CloseReason::Requested, self.now());
                    self.dbus.return_empty(invocation);
                    self.emit_effects(outcome.effects)?;
                }
                DbusRequest::Capabilities { invocation } => {
                    self.dbus.return_capabilities(invocation);
                }
                DbusRequest::ServerInformation { invocation } => {
                    self.dbus.return_server_information(invocation);
                }
                DbusRequest::FeatureLost => {
                    return Err("notification service lost its session-bus name".into());
                }
            }
        }
        Ok(())
    }

    fn expire_due(&mut self) -> Result<(), String> {
        let now = self.now();
        let due: Vec<_> = self
            .state
            .records()
            .iter()
            .filter(|record| record.deadline.is_some_and(|deadline| deadline <= now))
            .map(|record| record.lifecycle)
            .collect();
        for lifecycle in due {
            let effects = self.state.expire(lifecycle, now).effects;
            self.emit_effects(effects)?;
        }
        Ok(())
    }

    fn emit_effects(&self, effects: Vec<NotificationEffect>) -> Result<(), String> {
        for effect in effects {
            let NotificationEffect::Close { lifecycle, reason } = effect;
            self.dbus
                .emit_closed(lifecycle.id.get(), close_reason_code(reason))?;
        }
        Ok(())
    }

    fn rearm_expiry(&self) -> Result<(), String> {
        let Some(deadline) = self.state.next_deadline() else {
            return self.timer.disarm();
        };
        self.timer.arm_after(
            deadline
                .saturating_sub(self.now())
                .max(Duration::from_nanos(1)),
        )
    }

    fn lifecycle_for(&self, id: u32) -> Option<LifecycleToken> {
        self.state
            .records()
            .iter()
            .find(|record| record.lifecycle.id.get() == id)
            .map(|record| record.lifecycle)
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }
}

fn close_reason_code(reason: CloseReason) -> u32 {
    match reason {
        CloseReason::Expired => 1,
        CloseReason::Dismissed => 2,
        CloseReason::Requested => 3,
        CloseReason::Undefined => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::close_reason_code;
    use crate::notification::model::CloseReason;

    #[test]
    fn close_reasons_map_to_the_freedesktop_wire_codes() {
        assert_eq!(close_reason_code(CloseReason::Expired), 1);
        assert_eq!(close_reason_code(CloseReason::Dismissed), 2);
        assert_eq!(close_reason_code(CloseReason::Requested), 3);
        assert_eq!(close_reason_code(CloseReason::Undefined), 4);
    }
}
