//! Battery charge and charging state, read from the kernel's power-supply class.
//!
//! A desktop has no battery, and that is an ordinary configuration rather than a fault: an absent
//! one resolves to [`None`] and the module does not appear. Drawing an empty battery for a
//! machine that runs on mains would be actively misleading.
//!
//! The class also lists mains adapters and, on some machines, peripheral batteries for a mouse or
//! a keyboard. Only a supply that reports itself as a system battery is read, so a wireless mouse
//! at 20% never becomes the laptop's charge on screen.

use std::fs::{read_dir, read_to_string};
use std::path::{Path, PathBuf};

const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// What the battery is currently doing.
///
/// These are exactly the states the kernel publishes. `Unknown` is kept rather than folded into
/// discharging because it is what a battery reports while the firmware is still working out the
/// answer, and guessing "discharging" there would show a fall that is not happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChargeState {
    Charging,
    Discharging,
    Full,
    /// Plugged in but deliberately not charging — a charge-limit threshold, usually.
    NotCharging,
    Unknown,
}

impl ChargeState {
    /// Parses the kernel's `status` file, whose values are a fixed set.
    fn parse(status: &str) -> Self {
        match status.trim() {
            "Charging" => Self::Charging,
            "Discharging" => Self::Discharging,
            "Full" => Self::Full,
            "Not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }
}

/// A system battery's charge and what it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Battery {
    pub percentage: u8,
    pub state: ChargeState,
}

/// Reads the first system battery, or `None` when the machine has none.
pub(crate) fn read() -> Option<Battery> {
    read_from(Path::new(POWER_SUPPLY_ROOT))
}

/// The same read against an explicit root, so the whole path is testable without a battery.
pub(crate) fn read_from(root: &Path) -> Option<Battery> {
    let supply = first_system_battery(root)?;
    let percentage = read_to_string(supply.join("capacity"))
        .ok()?
        .trim()
        .parse::<u16>()
        .ok()?;
    Some(Battery {
        // Firmware occasionally reports past full while calibrating; a bar has no room to explain
        // 103%, so it clamps.
        percentage: u8::try_from(percentage.min(100)).unwrap_or(100),
        state: read_to_string(supply.join("status"))
            .as_deref()
            .map_or(ChargeState::Unknown, ChargeState::parse),
    })
}

/// The first supply that is a system battery, in sorted order.
///
/// Both conditions matter. `type` filters out the mains adapter, which is also a power supply but
/// has no charge; `scope` filters out peripheral batteries, which are batteries but not this
/// machine's. A supply that states no scope is a system one — the attribute is optional and only
/// peripherals bother to set it.
fn first_system_battery(root: &Path) -> Option<PathBuf> {
    let mut supplies: Vec<PathBuf> = read_dir(root)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|supply| is_system_battery(supply))
        .collect();
    supplies.sort();
    supplies.into_iter().next()
}

fn is_system_battery(supply: &Path) -> bool {
    let kind = read_to_string(supply.join("type")).unwrap_or_default();
    if kind.trim() != "Battery" {
        return false;
    }
    match read_to_string(supply.join("scope")) {
        Ok(scope) => scope.trim() == "System",
        // No scope attribute at all is the common case for a laptop battery.
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    /// One entry in a synthetic power-supply tree: name, type, optional scope, capacity, status.
    struct Supply<'a> {
        name: &'a str,
        kind: &'a str,
        scope: Option<&'a str>,
        capacity: &'a str,
        status: &'a str,
    }

    fn power_supply(supplies: &[Supply<'_>], tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("wayface-battery-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).expect("root");
        for supply in supplies {
            let path = root.join(supply.name);
            create_dir_all(&path).expect("supply directory");
            write(path.join("type"), format!("{}\n", supply.kind)).expect("type");
            write(path.join("capacity"), format!("{}\n", supply.capacity)).expect("capacity");
            write(path.join("status"), format!("{}\n", supply.status)).expect("status");
            if let Some(scope) = supply.scope {
                write(path.join("scope"), format!("{scope}\n")).expect("scope");
            }
        }
        root
    }

    fn laptop_battery(name: &str, capacity: &str, status: &str) -> Supply<'static> {
        Supply {
            name: Box::leak(name.to_owned().into_boxed_str()),
            kind: "Battery",
            scope: None,
            capacity: Box::leak(capacity.to_owned().into_boxed_str()),
            status: Box::leak(status.to_owned().into_boxed_str()),
        }
    }

    #[test]
    fn every_state_the_kernel_publishes_is_kept_distinct() {
        assert_eq!(ChargeState::parse("Charging\n"), ChargeState::Charging);
        assert_eq!(
            ChargeState::parse("Discharging\n"),
            ChargeState::Discharging
        );
        assert_eq!(ChargeState::parse("Full\n"), ChargeState::Full);
        assert_eq!(
            ChargeState::parse("Not charging\n"),
            ChargeState::NotCharging
        );
        // Unknown is a real answer the firmware gives, not a parse failure to smooth over:
        // guessing "discharging" would show a fall that is not happening.
        assert_eq!(ChargeState::parse("Unknown\n"), ChargeState::Unknown);
        assert_eq!(ChargeState::parse(""), ChargeState::Unknown);
    }

    #[test]
    fn a_machine_with_no_battery_reports_nothing() {
        assert!(read_from(Path::new("/nonexistent/power_supply")).is_none());
        assert!(read_from(&power_supply(&[], "empty")).is_none());
    }

    #[test]
    fn the_mains_adapter_is_not_a_battery() {
        let root = power_supply(
            &[Supply {
                name: "AC",
                kind: "Mains",
                scope: None,
                capacity: "0",
                status: "Unknown",
            }],
            "mains-only",
        );

        // A mains adapter is a power supply with no charge. Reading it would report 0%.
        assert!(read_from(&root).is_none());
    }

    #[test]
    fn a_peripherals_battery_is_never_this_machines_charge() {
        let root = power_supply(
            &[
                Supply {
                    name: "hidpp_battery_0",
                    kind: "Battery",
                    scope: Some("Device"),
                    capacity: "20",
                    status: "Discharging",
                },
                laptop_battery("BAT0", "85", "Charging"),
            ],
            "peripheral",
        );

        // Sorted order would put the mouse first; scope is what keeps it off the bar.
        let read = read_from(&root).expect("the system battery is found");
        assert_eq!(read.percentage, 85);
        assert_eq!(read.state, ChargeState::Charging);
    }

    #[test]
    fn a_system_battery_without_a_scope_attribute_still_counts() {
        // The attribute is optional and only peripherals bother to set it, so its absence must
        // not exclude the one battery most laptops actually have.
        let root = power_supply(&[laptop_battery("BAT0", "42", "Discharging")], "no-scope");

        let read = read_from(&root).expect("found");
        assert_eq!(read.percentage, 42);
        assert_eq!(read.state, ChargeState::Discharging);
    }

    #[test]
    fn a_charge_past_full_clamps_to_what_a_module_can_state() {
        let root = power_supply(&[laptop_battery("BAT0", "103", "Full")], "overfull");

        assert_eq!(read_from(&root).expect("found").percentage, 100);
    }

    #[test]
    fn an_unreadable_status_still_reports_the_charge() {
        let root = power_supply(&[laptop_battery("BAT0", "77", "Discharging")], "no-status");
        std::fs::remove_file(root.join("BAT0/status")).expect("remove");

        // The percentage is the reading that matters; an absent status is Unknown, not a reason
        // to drop the whole module.
        let read = read_from(&root).expect("found");
        assert_eq!(read.percentage, 77);
        assert_eq!(read.state, ChargeState::Unknown);
    }
}
