//! A tray item: an application's own mark, carried by the handle the runtime assigned it.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::platform::tray::{ItemStatus, TrayItem};

/// A generic tray glyph, for an item whose own icon could not be resolved by name.
const GLYPH_TRAY_ITEM: &str = "\u{f0eb}";

/// One tray item: its icon and nothing else.
///
/// No text — an application is recognised by its icon, and a row of names would crowd out the
/// readings the bar exists to show. An item needing attention is tinted rather than badged: a
/// badge says "unread", which is a notification's word, and an application asking for attention
/// is making a different claim.
pub(crate) fn tray(handle: usize, item: &TrayItem) -> ModuleContent {
    let content = ModuleContent::glyph(
        ModuleId::Tray(handle),
        GLYPH_TRAY_ITEM,
        if item.status == ItemStatus::NeedsAttention {
            ModuleTint::Warning
        } else {
            ModuleTint::Normal
        },
    );
    // An item with an icon — named or published as pixels — draws that instead of the generic
    // glyph. The glyph is what is left when an application offers neither.
    if item.icon_name.is_some() || item.icon_pixels.is_some() {
        content.with_bitmap_slot()
    } else {
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tray_item(id: &str, title: &str, status: ItemStatus) -> TrayItem {
        TrayItem {
            service: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
            id: id.into(),
            title: title.into(),
            icon_name: None,
            icon_theme_path: None,
            icon_pixels: None,
            only_menu: false,
            has_menu: false,
            status,
        }
    }

    #[test]
    fn a_tray_item_is_its_icon_and_nothing_else() {
        // Even a machine-generated id stays out of the bar: the icon is the identity.
        let item = tray(
            0,
            &tray_item("discord_status_icon_1", "", ItemStatus::Active),
        );

        assert_eq!(item.value(), None);
    }

    #[test]
    fn an_item_asking_for_attention_is_tinted_rather_than_badged() {
        let calm = tray(0, &tray_item("app", "App", ItemStatus::Active));
        let urgent = tray(0, &tray_item("app", "App", ItemStatus::NeedsAttention));

        // A badge says "unread", which is a notification's word. An application asking for
        // attention is making a different claim.
        assert_eq!(calm.tint, ModuleTint::Normal);
        assert_eq!(urgent.tint, ModuleTint::Warning);
        assert!(!urgent.badge);
    }

    #[test]
    fn each_tray_handle_is_its_own_module() {
        let first = tray(0, &tray_item("a", "A", ItemStatus::Active));
        let second = tray(1, &tray_item("b", "B", ItemStatus::Active));

        assert_ne!(first.id, second.id);
    }
}
