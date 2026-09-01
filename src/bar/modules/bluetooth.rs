//! The Bluetooth radio, and how many devices it is carrying.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::platform::system_services::BluetoothState;
use crate::shared::ui::glyph::{BLUETOOTH, BLUETOOTH_CONNECTED, BLUETOOTH_OFF};

/// Whether the Bluetooth radio is on, and how many devices it is carrying.
///
/// Switched off is muted rather than absent: the adapter exists, and a user who turned it off
/// benefits from seeing that it is off rather than from the module disappearing. The count is
/// always stated — a zero beside a powered radio answers "is anything actually connected?"
/// without opening anything — and only a radio with connections wears the accent.
pub(crate) fn bluetooth(state: BluetoothState, connected: u32) -> ModuleContent {
    let (glyph, tint) = match state {
        BluetoothState::Off => (BLUETOOTH_OFF, ModuleTint::Muted),
        BluetoothState::Powered if connected > 0 => (BLUETOOTH_CONNECTED, ModuleTint::Engaged),
        BluetoothState::Powered => (BLUETOOTH, ModuleTint::Normal),
    };
    ModuleContent::valued(ModuleId::Bluetooth, glyph, connected.to_string(), tint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_always_states_its_count_and_only_connections_wear_the_accent() {
        let off = bluetooth(BluetoothState::Off, 0);
        let idle = bluetooth(BluetoothState::Powered, 0);
        let busy = bluetooth(BluetoothState::Powered, 2);

        // Even a zero is an answer: "is anything actually connected?" without opening anything.
        assert_eq!(off.value(), Some("0"));
        assert_eq!(idle.value(), Some("0"));
        assert_eq!(busy.value(), Some("2"));
        assert_eq!(off.tint, ModuleTint::Muted);
        assert_eq!(idle.tint, ModuleTint::Normal);
        assert_eq!(busy.tint, ModuleTint::Engaged);
        assert_ne!(idle.glyph, busy.glyph);
    }
}
