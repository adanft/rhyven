//! Display brightness, read from the kernel's backlight class and written via logind or sysfs.
//!
//! Not every machine has a backlight. A desktop with an external monitor exposes none at all, and
//! that is an ordinary configuration rather than a fault — so an absent device resolves to
//! [`None`] and the module simply does not appear. A bar that drew a brightness control for
//! hardware that cannot dim is worse than one that draws nothing.
//!
//! Reading is plain sysfs and needs no privileges. Writing goes through
//! `org.freedesktop.login1.Session.SetBrightness` first (which systemd-logind exposes to the
//! active seat without udev rules or setuid binaries), falling back to a direct sysfs write on
//! systems where the user has group/udev write access to `/sys/class/backlight/*/brightness`.

use super::system_bus::SystemBus;
use std::fs::{read_dir, read_to_string, write};
use std::path::{Path, PathBuf};

const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
#[cfg(not(test))]
const BACKLIGHT_SUBSYSTEM: &str = "backlight";

/// One backlight device's current level as a whole percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Brightness {
    pub percentage: u8,
}

/// Turns a raw level and its maximum into a percentage.
///
/// A zero maximum is refused rather than treated as an empty scale: the kernel does not publish
/// one, so seeing it means the file was truncated or is not a backlight at all, and dividing by
/// it would produce a confident wrong answer.
pub(crate) fn resolve(current: u64, maximum: u64) -> Option<Brightness> {
    if maximum == 0 {
        return None;
    }
    let scaled = current.min(maximum).saturating_mul(200) / maximum;
    Some(Brightness {
        percentage: u8::try_from(scaled.div_ceil(2)).unwrap_or(100).min(100),
    })
}

/// Reads the backlight this shell controls, or `None` when the machine has none.
pub(crate) fn read() -> Option<Brightness> {
    read_from(Path::new(BACKLIGHT_ROOT))
}

/// The same read against an explicit root, so the whole path is testable without real hardware.
pub(crate) fn read_from(root: &Path) -> Option<Brightness> {
    let device = first_device(root)?;
    let current = read_number(&device.join("brightness"))?;
    let maximum = read_number(&device.join("max_brightness"))?;
    resolve(current, maximum)
}

/// Converts a target percentage (`0..=100`) to a raw kernel brightness level in `0..=maximum`.
///
/// Matches [`resolve`] with round-to-nearest integer scaling, and guarantees that any non-zero
/// percentage maps to at least `1` so coarse panels (e.g. `max_brightness = 15`) are never blanked
/// at `1%`.
pub(crate) fn raw_level(percentage: u8, maximum: u64) -> Option<u32> {
    if maximum == 0 {
        return None;
    }
    let percentage = u64::from(percentage.min(100));
    let scaled = percentage.saturating_mul(maximum).saturating_add(50) / 100;
    let clamped = if percentage > 0 {
        scaled.max(1).min(maximum)
    } else {
        0
    };
    u32::try_from(clamped).ok()
}

/// Writes a raw level directly to `<device>/brightness` as a fallback when logind is absent or
/// declines, for sessions with direct `video`/udev write permissions.
fn write_sysfs_level(device: &Path, level: u32) -> bool {
    write(device.join("brightness"), format!("{level}\n")).is_ok()
}

/// Sets the backlight to a whole percentage.
///
/// Addressed to the same device the level was read from. Without naming it, a laptop that exposes
/// both `acpi_video0` and `intel_backlight` could end up reading one screen's level and moving
/// the other's.
///
/// Tries `org.freedesktop.login1.Session.SetBrightness` first, then falls back to writing sysfs
/// directly if the user already holds write permission on the device node.
#[cfg(not(test))]
pub(crate) fn set(bus: Option<&SystemBus>, percentage: u8) -> bool {
    let Some(device) = first_device(Path::new(BACKLIGHT_ROOT)) else {
        return false;
    };
    let Some(name) = device.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(maximum) = read_number(&device.join("max_brightness")) else {
        return false;
    };
    let Some(level) = raw_level(percentage.min(100), maximum) else {
        return false;
    };
    let via_logind = match bus {
        Some(bus) => super::logind::set_brightness(bus, BACKLIGHT_SUBSYSTEM, name, level),
        None => SystemBus::connect().is_some_and(|bus| {
            super::logind::set_brightness(&bus, BACKLIGHT_SUBSYSTEM, name, level)
        }),
    };
    via_logind || write_sysfs_level(&device, level)
}

/// What the test build runs instead: the request is recorded, and the screen is never touched.
///
/// Recorded without resolving a device, because whether the machine running the tests has a
/// backlight at all is a fact about that machine, not about the code under test.
#[cfg(test)]
pub(crate) fn set(_bus: Option<&SystemBus>, percentage: u8) -> bool {
    crate::platform::machine_writes::record(format!("backlight set {}%", percentage.min(100)));
    true
}

/// The name of the device this shell reads and writes.
#[cfg(test)]
fn device_name(root: &Path) -> Option<String> {
    first_device(root)?.file_name()?.to_str().map(str::to_owned)
}

/// The level one step of a wheel or a key asks for, saturating at both ends.
///
/// Floored at one rather than zero: a screen taken to zero is a screen the user cannot find their
/// way back from, since the control they would use to raise it is no longer visible.
pub(crate) fn stepped(current: u8, steps: i32, step: i32) -> u8 {
    i32::from(current)
        .saturating_add(steps.saturating_mul(step))
        .clamp(1, 100) as u8
}

/// Which backlight to read and write, of however many the kernel exposes.
///
/// A laptop commonly exposes two: `acpi_video0`, the interface the firmware offers, and the one
/// the graphics driver owns — `intel_backlight`, `amdgpu_bl0`, `nvidia_wmi_ec_backlight`. They
/// are ranked by the `type` the kernel publishes for each, and the driver's own is preferred:
/// the firmware interface is the one that is frequently present and does nothing, which is why
/// distributions default to `acpi_backlight=native` on the hardware where it matters.
///
/// This is a judgement, not a fact the kernel states, and it is one place so it can be reversed
/// in one place. Sorted by name within a rank, so a machine with two of the same kind still
/// picks the same one every start.
fn first_device(root: &Path) -> Option<PathBuf> {
    let mut devices: Vec<PathBuf> = read_dir(root)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    devices.sort_by_key(|device| (rank(device), device.clone()));
    devices.into_iter().next()
}

/// Lower sorts first. A device that publishes no `type` sits between the two known ones rather
/// than last: it is a real backlight the kernel simply did not label.
fn rank(device: &Path) -> u8 {
    match read_to_string(device.join("type"))
        .unwrap_or_default()
        .trim()
    {
        "raw" => 0,
        "platform" => 1,
        "firmware" => 3,
        _ => 2,
    }
}

/// Reads a sysfs file holding a single integer. Trailing newline included, which every one has.
fn read_number(path: &Path) -> Option<u64> {
    read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    /// Builds a synthetic backlight tree with a `type` per device, which is what selection turns
    /// on when a laptop exposes more than one.
    fn typed_sysfs(devices: &[(&str, &str, u64, u64)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rhyven-backlight-typed-{}-{:p}",
            std::process::id(),
            devices
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (name, kind, current, maximum) in devices {
            let device = root.join(name);
            create_dir_all(&device).expect("device directory");
            write(device.join("brightness"), format!("{current}\n")).expect("brightness");
            write(device.join("max_brightness"), format!("{maximum}\n")).expect("max");
            if !kind.is_empty() {
                write(device.join("type"), format!("{kind}\n")).expect("type");
            }
        }
        create_dir_all(&root).expect("root");
        root
    }

    /// Builds a synthetic backlight tree, so every path above is exercised without hardware that
    /// most development machines do not have.
    fn sysfs(devices: &[(&str, u64, u64)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rhyven-backlight-{}-{:p}",
            std::process::id(),
            devices
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (name, current, maximum) in devices {
            let device = root.join(name);
            create_dir_all(&device).expect("device directory");
            write(device.join("brightness"), format!("{current}\n")).expect("brightness");
            write(device.join("max_brightness"), format!("{maximum}\n")).expect("max");
        }
        create_dir_all(&root).expect("root");
        root
    }

    #[test]
    fn a_level_becomes_a_percentage_of_its_own_maximum() {
        // The scale is per-device and arbitrary:
        assert_eq!(resolve(0, 255), Some(Brightness { percentage: 0 }));
        assert_eq!(resolve(255, 255), Some(Brightness { percentage: 100 }));
        assert_eq!(resolve(128, 255), Some(Brightness { percentage: 50 }));
        // A device with a huge scale reports the same percentage as a small one.
        assert_eq!(resolve(48_000, 96_000), Some(Brightness { percentage: 50 }));
    }

    #[test]
    fn an_impossible_scale_is_refused_rather_than_divided_by() {
        // The kernel never publishes a zero maximum, so seeing one means the file was truncated
        // or is not a backlight — either way there is no percentage to state.
        assert!(resolve(10, 0).is_none());
    }

    #[test]
    fn a_level_above_its_maximum_still_reads_as_full() {
        assert_eq!(resolve(300, 255), Some(Brightness { percentage: 100 }));
    }

    #[test]
    fn a_machine_with_no_backlight_reports_nothing_rather_than_zero() {
        // A desktop exposes no backlight class at all. That is an ordinary configuration, and
        // zero percent would read as a screen turned off.
        assert!(read_from(Path::new("/nonexistent/backlight")).is_none());
        assert!(read_from(&sysfs(&[])).is_none());
    }

    #[test]
    fn the_first_device_in_sorted_order_is_the_one_read() {
        let root = sysfs(&[("intel_backlight", 128, 255), ("zz_other", 255, 255)]);

        assert_eq!(read_from(&root), Some(Brightness { percentage: 50 }));
    }

    #[test]
    fn a_device_missing_its_maximum_is_not_reported() {
        let root = sysfs(&[("broken", 10, 100)]);
        std::fs::remove_file(root.join("broken/max_brightness")).expect("remove");

        assert!(read_from(&root).is_none());
    }

    #[test]
    fn one_step_moves_the_level_by_one_step() {
        assert_eq!(stepped(50, 1, 5), 55);
        assert_eq!(stepped(50, -1, 5), 45);
        assert_eq!(stepped(50, 0, 5), 50);
    }

    #[test]
    fn a_screen_is_never_taken_all_the_way_down() {
        // A screen at zero is one the user cannot find their way back from: the control they
        // would raise it with is no longer visible.
        assert_eq!(stepped(3, -1, 5), 1);
        assert_eq!(stepped(1, -1, 5), 1);
        assert_eq!(stepped(1, -20, 5), 1);
    }

    #[test]
    fn a_level_saturates_at_full_rather_than_wrapping() {
        assert_eq!(stepped(98, 1, 5), 100);
        assert_eq!(stepped(100, 1, 5), 100);
    }

    #[test]
    fn a_gesture_large_enough_to_overflow_still_lands_on_a_level() {
        // The notch count comes from the compositor, and nothing here should panic on one.
        assert_eq!(stepped(50, i32::MAX, 5), 100);
        assert_eq!(stepped(50, i32::MIN, 5), 1);
    }

    #[test]
    fn the_drivers_own_backlight_is_preferred_over_the_firmwares() {
        // A laptop commonly exposes both, and the firmware one is the one that is frequently
        // present and does nothing. Sorted by name, `acpi_video0` would win.
        let root = typed_sysfs(&[
            ("acpi_video0", "firmware", 5, 10),
            ("intel_backlight", "raw", 300, 1000),
        ]);

        let chosen = device_name(&root);
        let level = read_from(&root);

        assert_eq!(chosen.as_deref(), Some("intel_backlight"));
        assert_eq!(level, Some(Brightness { percentage: 30 }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_platform_backlight_beats_the_firmware_one_too() {
        let root = typed_sysfs(&[
            ("acpi_video0", "firmware", 5, 10),
            ("thinkpad_screen", "platform", 2, 10),
        ]);

        assert_eq!(device_name(&root).as_deref(), Some("thinkpad_screen"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unlabelled_backlight_still_beats_the_firmware_one() {
        // It is a real backlight the kernel simply did not label, and preferring the firmware
        // interface over it would be preferring the one known to be inert.
        let root = typed_sysfs(&[("acpi_video0", "firmware", 5, 10), ("odd_bl", "", 4, 10)]);

        assert_eq!(device_name(&root).as_deref(), Some("odd_bl"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_of_the_same_kind_pick_the_same_one_every_start() {
        // A level that moved to a different screen between restarts would be worse than one that
        // picked the less useful screen consistently.
        let root = typed_sysfs(&[("card1_bl", "raw", 1, 10), ("card0_bl", "raw", 9, 10)]);

        assert_eq!(device_name(&root).as_deref(), Some("card0_bl"));
        assert_eq!(device_name(&root), device_name(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_machine_with_no_backlight_names_no_device() {
        // Which is what stops a write being addressed to nothing.
        let root = typed_sysfs(&[]);

        // `set` is not exercised here: it resolves the real root, and on a machine that has a
        // backlight this test would change the screen of whoever ran it.
        assert!(device_name(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_level_scales_accurately_and_never_blanks_coarse_panels_at_one_percent() {
        assert_eq!(raw_level(50, 0), None);
        assert_eq!(raw_level(0, 255), Some(0));
        assert_eq!(raw_level(100, 255), Some(255));
        assert_eq!(raw_level(120, 255), Some(255));
        assert_eq!(raw_level(50, 255), Some(128));
        assert_eq!(raw_level(50, 96_000), Some(48_000));
        // Coarse panel (`max_brightness = 15`): 1% must stay at raw 1, never 0.
        assert_eq!(raw_level(1, 15), Some(1));
        assert_eq!(
            resolve(raw_level(30, 1000).unwrap().into(), 1000),
            Some(Brightness { percentage: 30 })
        );
    }

    #[test]
    fn direct_sysfs_fallback_writes_the_raw_level() {
        let root = sysfs(&[("intel_backlight", 10, 255)]);
        let device = root.join("intel_backlight");

        assert!(write_sysfs_level(&device, 128));
        assert_eq!(read_from(&root), Some(Brightness { percentage: 50 }));
        let _ = std::fs::remove_dir_all(&root);
    }
}
