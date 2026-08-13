//! The control centre as an overlay feature: reads on open, writes on press.

use super::model::{AudioInputs, Control, ControlIntent, controls};
use super::scene::{self, ControlTarget, Layout};
use crate::platform::audio::{self, AudioState, Device, Stream};
use crate::platform::backlight::{self, Brightness};
use crate::platform::bluetooth::{self, Device as BluetoothDevice};
use crate::platform::glib_context::{GlibContext, GlibPoll};
use crate::platform::preferences;
use crate::platform::system_bus::SystemBus;
use crate::platform::system_services::{self, SystemServices};
use crate::platform::wifi::{self, Network};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    FeatureSources, OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, PointerCursor,
    SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::{Theme, ThemeId};
use std::time::Duration;

pub(crate) struct ControlCenterFeature {
    /// The main context the bus dispatches through, and which this overlay's poll cycle drives.
    ///
    /// A synchronous property read works without one, which is why the panel could be built
    /// before this existed. Anything arriving unprompted — a signal, an incoming method call on an
    /// object this shell exports — needs a context somebody iterates, and GLib's default one is
    /// iterated by nobody here.
    context: Option<GlibContext>,
    /// The acquired poll transaction for the cycle in flight, between `prepare_sources` and
    /// `sources_ready`. Held rather than passed, because the session hands descriptors around by
    /// index and knows nothing about what produced them.
    plan: Option<GlibPoll>,
    /// The system bus, absent when there is none to reach. Without it the network, Bluetooth,
    /// and power rows simply do not appear — the panel still offers whatever else it can.
    bus: Option<SystemBus>,
    audio: AudioState,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    /// What each application is playing at. Re-read with the rest, since a program that starts
    /// or stops playing changes the panel's contents rather than one of its values.
    streams: Vec<Stream>,
    /// What is in range. Empty when the radio is off, which is also when the list is not offered.
    networks: Vec<Network>,
    /// What the adapter knows about. Empty when the radio is off, which is also when it is not
    /// offered.
    bluetooth_devices: Vec<BluetoothDevice>,
    brightness: Option<Brightness>,
    services: SystemServices,
    rows: Vec<Control>,
    hovered: Option<ControlTarget>,
    /// True while a press is held on a slider, so dragging across the track keeps setting it.
    dragging: Option<usize>,
    theme: Theme,
    width: i32,
    height: i32,
}

impl Default for ControlCenterFeature {
    fn default() -> Self {
        let context = GlibContext::new();
        // Connected with the context as thread-default, which is what binds everything the
        // connection later delivers to this overlay's poll cycle rather than to nowhere.
        let bus = match context.as_ref() {
            Some(context) => context.with_thread_default(SystemBus::connect),
            None => None,
        };
        let mut feature = Self {
            audio: audio::query(),
            outputs: audio::devices(audio::Direction::Output),
            inputs: audio::devices(audio::Direction::Input),
            streams: audio::streams(),
            networks: bus.as_ref().map(wifi::networks).unwrap_or_default(),
            bluetooth_devices: bluetooth::devices(),
            brightness: backlight::read(),
            services: bus.as_ref().map(system_services::read).unwrap_or_default(),
            bus,
            context,
            plan: None,
            rows: Vec::new(),
            hovered: None,
            dragging: None,
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            width: 0,
            height: 0,
        };
        feature.rebuild();
        feature
    }
}

impl ControlCenterFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height, &self.rows)
    }

    fn rebuild(&mut self) {
        self.rows = controls(
            AudioInputs {
                state: self.audio,
                outputs: self.outputs.clone(),
                inputs: self.inputs.clone(),
                streams: self.streams.clone(),
            },
            self.brightness,
            &self.services,
            self.networks.clone(),
            self.bluetooth_devices.clone(),
        );
    }

    /// Re-reads whatever a write may have changed.
    ///
    /// Reading back rather than assuming the write landed: a daemon can refuse — no permission, a
    /// hardware rfkill switch, an adapter that vanished — and a control that moved anyway would
    /// be telling the user something untrue about their own machine.
    fn refresh(&mut self) -> OverlayEffect {
        self.audio = audio::query();
        self.outputs = audio::devices(audio::Direction::Output);
        self.inputs = audio::devices(audio::Direction::Input);
        self.streams = audio::streams();
        self.brightness = backlight::read();
        if let Some(bus) = self.bus.as_ref() {
            self.services = system_services::read(bus);
            self.networks = wifi::networks(bus);
        }
        self.bluetooth_devices = bluetooth::devices();
        self.rebuild();
        OverlayEffect::Redraw
    }

    fn perform(&mut self, intent: ControlIntent) -> OverlayEffect {
        match intent {
            ControlIntent::SetVolume { direction, percent } => {
                audio::set_volume(self.audio.sink, direction, percent);
            }
            ControlIntent::ToggleMute { direction } => {
                audio::toggle_mute(direction);
            }
            ControlIntent::SetWireless(enabled) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_wireless_enabled(bus, enabled);
            }
            ControlIntent::SetBluetooth(powered) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_bluetooth_powered(bus, powered);
            }
            ControlIntent::UseBluetoothDevice { path } => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                // Whatever this device needs next. Pairing is the only one that opens a
                // conversation; the other two are immediate.
                let device = self
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.path == path);
                match device {
                    Some(device) if device.connected => bluetooth::disconnect(bus, &path),
                    Some(device) if device.paired => bluetooth::connect(bus, &path),
                    Some(_) => bluetooth::pair(bus, &path),
                    None => false,
                };
            }
            ControlIntent::JoinNetwork { ssid } => {
                wifi::join(&ssid, None);
            }
            ControlIntent::SetStreamVolume { id, percent } => {
                audio::set_stream_volume(id, percent);
            }
            ControlIntent::ToggleStreamMute { id } => {
                audio::toggle_stream_mute(id);
            }
            ControlIntent::SetDefaultDevice { direction, name } => {
                audio::set_default_device(direction, &name);
            }
            ControlIntent::SetPowerProfile(profile) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_power_profile(bus, profile);
            }
        }
        self.refresh()
    }

    fn press(&mut self, x: f32, y: f32) -> OverlayEffect {
        let layout = self.layout();
        match layout.target_at(x, y, &self.rows) {
            Some(ControlTarget::Track(index)) => {
                self.dragging = Some(index);
                let percent = layout.percent_at(&self.rows, index, x);
                match self.rows[index].slide_intent(percent) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            Some(ControlTarget::Glyph(index)) => match self.rows[index].press_intent(None) {
                Some(intent) => self.perform(intent),
                None => OverlayEffect::None,
            },
            Some(ControlTarget::Option { row, option }) => {
                match self.rows[row].press_intent(Some(option)) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            None => OverlayEffect::None,
        }
    }
}

impl ControlCenterFeature {
    /// Acquires this cycle's poll transaction, or reports nothing to watch.
    ///
    /// A context that will not acquire means something else on this thread holds it, which cannot
    /// happen here — but reporting no descriptors is the honest answer either way, and the next
    /// cycle asks again.
    fn prepare_bus(&mut self) -> FeatureSources {
        let Some(context) = self.context.as_ref() else {
            return FeatureSources::default();
        };
        let Ok(plan) = context.prepare_poll() else {
            return FeatureSources::default();
        };
        let timeout = match plan.timeout() {
            // GLib spells "no deadline of my own" as -1, which is the session's default too.
            negative if negative < 0 => None,
            milliseconds => Some(Duration::from_millis(milliseconds as u64)),
        };
        let fds = plan.fds().collect();
        self.plan = Some(plan);
        FeatureSources { fds, timeout }
    }

    /// Dispatches whatever the bus delivered this cycle.
    fn dispatch_bus(&mut self, revents: &[i16]) -> OverlayEffect {
        let (Some(context), Some(plan)) = (self.context.as_ref(), self.plan.take()) else {
            return OverlayEffect::None;
        };
        // A failed completion has already released the context by dropping the plan, and the next
        // cycle prepares a fresh one. There is nothing here to report to the user.
        let _ = context.complete_poll(plan, revents);
        OverlayEffect::None
    }
}

impl OverlayFeature for ControlCenterFeature {
    fn prepare_sources(&mut self) -> FeatureSources {
        self.prepare_bus()
    }

    fn sources_ready(&mut self, revents: &[i16]) -> OverlayEffect {
        self.dispatch_bus(revents)
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height, &self.rows).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            SessionInputEvent::PointerPressed { x, y, .. } => self.press(x as f32, y as f32),
            SessionInputEvent::PointerMoved { x, y } => {
                // A held press on a track keeps setting it, so a drag behaves like a slider
                // rather than like a series of separate clicks.
                if let Some(index) = self.dragging {
                    let percent = self.layout().percent_at(&self.rows, index, x as f32);
                    if let Some(intent) = self.rows[index].slide_intent(percent) {
                        return self.perform(intent);
                    }
                }
                let hovered = self.layout().target_at(x as f32, y as f32, &self.rows);
                if std::mem::replace(&mut self.hovered, hovered) == hovered {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerReleased { .. } => {
                self.dragging = None;
                OverlayEffect::None
            }
            SessionInputEvent::PointerLeft => {
                self.dragging = None;
                if self.hovered.take().is_none() {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(
            &self.rows,
            self.hovered,
            self.services.avatar.as_deref(),
            &self.theme,
            width,
            height,
        )
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(ControlCenterFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::audio::Endpoint;
    use crate::platform::system_services::{BluetoothState, PowerProfile};

    /// A feature with a known state and no bus, so nothing here can reach a real daemon.
    pub(super) fn fixture() -> ControlCenterFeature {
        let mut feature = ControlCenterFeature {
            bus: None,
            context: None,
            plan: None,
            audio: AudioState {
                sink: Endpoint {
                    volume: 40,
                    muted: false,
                    available: true,
                },
                source: Endpoint::default(),
            },
            brightness: None,
            services: SystemServices {
                power_profile: Some(PowerProfile::Balanced),
                link: None,
                bluetooth: Some(BluetoothState::Powered),
                wireless_enabled: Some(true),
                avatar: None,
            },
            outputs: Vec::new(),
            inputs: Vec::new(),
            streams: Vec::new(),
            networks: Vec::new(),
            bluetooth_devices: Vec::new(),
            rows: Vec::new(),
            hovered: None,
            dragging: None,
            theme: Theme::DEFAULT,
            width: 1920,
            height: 1080,
        };
        feature.rebuild();
        feature
    }

    #[test]
    fn the_panel_offers_only_what_this_machine_has() {
        let feature = fixture();

        // No microphone and no backlight in the fixture, so neither gets a row.
        let ids: Vec<_> = feature.rows.iter().map(|row| row.id).collect();
        assert_eq!(
            ids,
            vec![
                super::super::model::ControlId::OutputVolume,
                super::super::model::ControlId::Wireless,
                super::super::model::ControlId::Bluetooth,
                super::super::model::ControlId::PowerProfile,
            ]
        );
    }

    #[test]
    fn without_a_system_bus_a_switch_press_changes_nothing() {
        let mut feature = fixture();
        let before = feature.services.clone();

        // The rows still draw — they were read before the bus went away — but pressing one
        // cannot pretend to have worked.
        let effect = feature.perform(ControlIntent::SetWireless(false));

        assert_eq!(effect, OverlayEffect::None);
        assert_eq!(feature.services, before);
    }

    #[test]
    fn a_press_outside_every_control_is_inert() {
        let mut feature = fixture();

        assert_eq!(feature.press(0.0, 0.0), OverlayEffect::None);
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn releasing_ends_a_drag() {
        let mut feature = fixture();
        feature.dragging = Some(0);

        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        assert!(feature.dragging.is_none());
    }

    #[test]
    fn leaving_the_surface_ends_a_drag_too() {
        let mut feature = fixture();
        feature.dragging = Some(0);

        feature.handle_input(SessionInputEvent::PointerLeft);

        // Otherwise the pointer could return anywhere on screen and resume setting a volume.
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn escape_closes_the_panel() {
        let mut feature = fixture();

        let effect = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });

        assert_eq!(effect, OverlayEffect::Dismiss);
    }

    #[test]
    fn the_panel_the_session_clips_to_is_the_one_hit_testing_uses() {
        let feature = fixture();

        assert_eq!(feature.panel_bounds(1920, 1080), feature.layout().panel);
    }

    #[test]
    fn without_a_context_the_panel_asks_for_nothing_to_be_watched() {
        // A machine with no bus still opens the panel. Reporting a descriptor there would have the
        // session poll something nobody reads, and reporting a timeout would wake it for nothing.
        let mut feature = fixture();

        let requested = feature.prepare_sources();

        assert!(requested.fds.is_empty());
        assert!(requested.timeout.is_none());
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
    }
}

#[cfg(test)]
mod live_probe {
    use super::tests::fixture;
    use super::*;

    /// Prepares and completes one real cycle against the real bus.
    ///
    /// Asserts nothing about what is on the machine — a container has no system bus, and that is
    /// an ordinary environment. What it proves is that the acquisition, the query, and the
    /// completion agree with each other, which nothing synthetic can show.
    #[test]
    fn one_poll_cycle_against_the_real_bus_balances() {
        let Some(context) = GlibContext::new() else {
            return;
        };
        let Some(_bus) = context.with_thread_default(SystemBus::connect) else {
            return;
        };
        let mut feature = fixture();
        feature.context = Some(context);

        let requested = feature.prepare_sources();
        // A live connection always watches at least its own socket.
        assert!(!requested.fds.is_empty());

        let quiet = vec![0i16; requested.fds.len()];
        assert!(matches!(feature.sources_ready(&quiet), OverlayEffect::None));
        // The plan is consumed, so the next cycle acquires cleanly rather than finding it held.
        assert!(feature.plan.is_none());
        assert!(!feature.prepare_sources().fds.is_empty());
    }
}
