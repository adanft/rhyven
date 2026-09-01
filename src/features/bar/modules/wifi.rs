//! The wireless radio: connected with a strength, idle, or off.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::platform::system_services::WirelessConnection;
use crate::shared::ui::glyph::{WIFI_CONNECTED, WIFI_IDLE, WIFI_OFF};

/// The wireless radio's own state, whether or not it carries the default route.
///
/// A wired link gets no module at all: a cable is not a stance anyone reads or toggles from a
/// bar. The radio is — so the module exists exactly when the machine has one, shows the signal
/// the radio is carrying while it is connected, and stays visible dimmed when someone switched
/// it off.
pub(crate) fn wifi(
    wireless: Option<&WirelessConnection>,
    wireless_enabled: Option<bool>,
) -> Option<ModuleContent> {
    let enabled = wireless_enabled?;
    if let Some(connection) = wireless {
        return Some(ModuleContent::valued(
            ModuleId::Wifi,
            WIFI_CONNECTED,
            format!("{}%", connection.strength),
            ModuleTint::Engaged,
        ));
    }
    Some(if enabled {
        ModuleContent::glyph(ModuleId::Wifi, WIFI_IDLE, ModuleTint::Normal)
    } else {
        ModuleContent::glyph(ModuleId::Wifi, WIFI_OFF, ModuleTint::Muted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wifi_module_reports_the_radio_not_the_route() {
        // No wireless hardware, no module — not even a dimmed one.
        assert!(wifi(None, None).is_none());
        // A radio that is on but carrying nothing still shows; one switched off shows dimmed.
        let idle = wifi(None, Some(true)).expect("an idle radio still shows");
        assert_eq!(idle.tint, ModuleTint::Normal);
        assert!(idle.value().is_none());
        let off = wifi(None, Some(false)).expect("a radio switched off still shows");
        assert_eq!(off.tint, ModuleTint::Muted);
        // A connected radio states the signal and wears the accent — even beside a cable, whose
        // default route says nothing about whether the radio is carrying a network.
        let connected = wifi(
            Some(&WirelessConnection {
                ssid: None,
                strength: 76,
            }),
            Some(true),
        )
        .expect("a connected radio shows");
        assert_eq!(connected.value(), Some("76%"));
        assert_eq!(connected.tint, ModuleTint::Engaged);
    }
}
