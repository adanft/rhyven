//! Display brightness, read from the kernel's backlight class.
//!
//! Not every machine has a backlight. A desktop with an external monitor exposes none at all, and
//! that is an ordinary configuration rather than a fault — so an absent device resolves to
//! [`None`] and the module simply does not appear. A bar that drew a brightness control for
//! hardware that cannot dim is worse than one that draws nothing.
//!
//! Reading is plain sysfs and needs no privileges. Writing does, and this module deliberately
//! does not attempt it: raising the brightness is a job for a tool that already owns the
//! permission, and a shell that silently failed to set it would be worse than one that never
//! offered.

use std::fs::{read_dir, read_to_string};
use std::path::{Path, PathBuf};

const BACKLIGHT_ROOT: &str = "/sys/class/backlight";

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

/// Reads the first backlight device the kernel exposes, or `None` when there is none.
///
/// "First in sorted order" rather than a preference between `intel_backlight`, `amdgpu_bl0`, and
/// the rest: a machine with two is rare, the names are driver details, and a stable arbitrary
/// choice beats a ranking that would need updating for every new driver.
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

fn first_device(root: &Path) -> Option<PathBuf> {
    let mut devices: Vec<PathBuf> = read_dir(root)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    devices.sort();
    devices.into_iter().next()
}

/// Reads a sysfs file holding a single integer. Trailing newline included, which every one has.
fn read_number(path: &Path) -> Option<u64> {
    read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    /// Builds a synthetic backlight tree, so every path above is exercised without hardware that
    /// most development machines do not have.
    fn sysfs(devices: &[(&str, u64, u64)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "wayface-backlight-{}-{:p}",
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
}
