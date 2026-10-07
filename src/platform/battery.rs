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

/// Reads this machine's charge, or `None` when it has no battery.
pub(crate) fn read() -> Option<Battery> {
    read_from(Path::new(POWER_SUPPLY_ROOT))
}

/// The same read against an explicit root, so the whole path is testable without a battery.
pub(crate) fn read_from(root: &Path) -> Option<Battery> {
    let cells = system_batteries(root);
    if cells.is_empty() {
        return None;
    }
    Some(Battery {
        percentage: charge(&cells),
        state: state(&cells),
    })
}

/// One battery's reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    /// How much is in it and how much it holds, in whatever unit this machine reports. Absent
    /// when the battery publishes only a percentage.
    energy: Option<(u64, u64)>,
    percentage: u8,
    state: ChargeState,
}

/// What the machine has left, across every battery in it.
///
/// A laptop with two batteries is not exotic — several ThinkPads and Framework machines ship
/// that way — and reading only the first would report a full internal cell as a full machine
/// while its external one sits empty. Combined by energy, because two batteries rarely hold the
/// same amount and averaging their percentages would weigh a small one as heavily as a large one.
///
/// Percentages are averaged only when energy is not available from all of them. Mixing the two
/// would mean adding numbers in different units, which is worse than the coarser answer.
fn charge(cells: &[Cell]) -> u8 {
    let energies: Option<Vec<(u64, u64)>> = cells.iter().map(|cell| cell.energy).collect();
    let combined = energies.and_then(|energies| {
        let full: u64 = energies.iter().map(|(_, full)| *full).sum();
        let now: u64 = energies.iter().map(|(now, _)| *now).sum();
        // A machine whose batteries all report a zero capacity has nothing to divide by, and
        // the percentages each of them publishes are still an answer.
        (full > 0).then(|| now.saturating_mul(100) / full)
    });
    let percentage = combined.unwrap_or_else(|| {
        let total: u64 = cells.iter().map(|cell| u64::from(cell.percentage)).sum();
        total / cells.len() as u64
    });
    // Firmware occasionally reports past full while calibrating; a bar has no room to explain
    // 103%, so it clamps.
    u8::try_from(percentage.min(100)).unwrap_or(100)
}

/// What the machine is doing, across every battery in it.
///
/// Charging outranks everything: one battery filling while another drains is a machine on mains,
/// and telling the user it is discharging would have them looking for a charger they are already
/// using. Full is claimed only when every battery is, since a machine with one cell still empty
/// has somewhere left to put charge.
fn state(cells: &[Cell]) -> ChargeState {
    let any = |wanted: ChargeState| cells.iter().any(|cell| cell.state == wanted);
    if any(ChargeState::Charging) {
        ChargeState::Charging
    } else if cells.iter().all(|cell| cell.state == ChargeState::Full) {
        ChargeState::Full
    } else if any(ChargeState::Discharging) {
        ChargeState::Discharging
    } else if any(ChargeState::NotCharging) {
        ChargeState::NotCharging
    } else {
        ChargeState::Unknown
    }
}

/// Every supply that is a system battery, in sorted order, read.
///
/// Both conditions matter. `type` filters out the mains adapter, which is also a power supply but
/// has no charge; `scope` filters out peripheral batteries, which are batteries but not this
/// machine's. A supply that states no scope is a system one — the attribute is optional and only
/// peripherals bother to set it.
fn system_batteries(root: &Path) -> Vec<Cell> {
    let Ok(entries) = read_dir(root) else {
        return Vec::new();
    };
    let mut supplies: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|supply| is_system_battery(supply))
        .collect();
    supplies.sort();
    supplies
        .iter()
        .filter_map(|supply| read_cell(supply))
        .collect()
}

/// Reads one battery.
///
/// A battery with no readable percentage is dropped rather than counted as empty: a cell the
/// firmware is not reporting on is not a cell at zero, and averaging it in would show a fall
/// that is not happening.
fn read_cell(supply: &Path) -> Option<Cell> {
    let percentage = read_to_string(supply.join("capacity"))
        .ok()?
        .trim()
        .parse::<u16>()
        .ok()?;
    Some(Cell {
        // `energy_*` is microwatt-hours and `charge_*` is microamp-hours; a machine publishes one
        // or the other, and both describe the same thing to the same precision.
        energy: pair(supply, "energy").or_else(|| pair(supply, "charge")),
        percentage: u8::try_from(percentage.min(100)).unwrap_or(100),
        state: read_to_string(supply.join("status"))
            .as_deref()
            .map_or(ChargeState::Unknown, ChargeState::parse),
    })
}

/// One battery's current and full readings under a given prefix.
fn pair(supply: &Path, prefix: &str) -> Option<(u64, u64)> {
    let number = |name: String| -> Option<u64> {
        read_to_string(supply.join(name)).ok()?.trim().parse().ok()
    };
    // `_full_design` is deliberately not a fallback: it is what the battery held when it was
    // new, and using it would report a worn cell as never reaching full.
    Some((
        number(format!("{prefix}_now"))?,
        number(format!("{prefix}_full"))?,
    ))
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
            std::env::temp_dir().join(format!("rhyven-battery-{}-{tag}", std::process::id()));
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

    /// A synthetic tree of batteries that publish energy readings, which is what a real laptop
    /// does and what combining turns on.
    fn energetic(cells: &[(&str, u64, u64, &str)], tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rhyven-battery-energy-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).expect("root");
        for (name, now, full, status) in cells {
            let path = root.join(name);
            create_dir_all(&path).expect("supply directory");
            write(path.join("type"), "Battery\n").expect("type");
            write(path.join("status"), format!("{status}\n")).expect("status");
            write(path.join("energy_now"), format!("{now}\n")).expect("now");
            write(path.join("energy_full"), format!("{full}\n")).expect("full");
            let percentage = if *full > 0 { now * 100 / full } else { 0 };
            write(path.join("capacity"), format!("{percentage}\n")).expect("capacity");
        }
        root
    }

    #[test]
    fn two_batteries_report_what_the_machine_has_and_not_what_the_first_one_has() {
        // Several ThinkPads and Framework machines ship this way. Reading only the first would
        // call a full internal cell a full machine while its external one sits empty.
        let root = energetic(
            &[
                ("BAT0", 50_000, 50_000, "Full"),
                ("BAT1", 0, 50_000, "Discharging"),
            ],
            "half",
        );

        assert_eq!(
            read_from(&root),
            Some(Battery {
                percentage: 50,
                state: ChargeState::Discharging,
            })
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_large_battery_counts_for_more_than_a_small_one() {
        // Averaging the percentages would weigh a tiny external cell as heavily as the main one.
        let root = energetic(
            &[
                ("BAT0", 90_000, 90_000, "Full"),
                ("BAT1", 0, 10_000, "Discharging"),
            ],
            "weighted",
        );

        // Nine tenths of the machine's capacity is full, not half of it.
        assert_eq!(read_from(&root).map(|battery| battery.percentage), Some(90));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_battery_filling_means_the_machine_is_on_mains() {
        // Telling the user it is discharging would have them looking for a charger they are
        // already using.
        let root = energetic(
            &[
                ("BAT0", 10_000, 50_000, "Charging"),
                ("BAT1", 40_000, 50_000, "Discharging"),
            ],
            "charging",
        );

        assert_eq!(
            read_from(&root).map(|battery| battery.state),
            Some(ChargeState::Charging)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn full_is_claimed_only_when_every_battery_is() {
        // A machine with one cell still empty has somewhere left to put charge.
        let both = energetic(
            &[
                ("BAT0", 50_000, 50_000, "Full"),
                ("BAT1", 50_000, 50_000, "Full"),
            ],
            "full-both",
        );
        let one = energetic(
            &[
                ("BAT0", 50_000, 50_000, "Full"),
                ("BAT1", 10_000, 50_000, "Not charging"),
            ],
            "full-one",
        );

        assert_eq!(
            read_from(&both).map(|battery| battery.state),
            Some(ChargeState::Full)
        );
        assert_eq!(
            read_from(&one).map(|battery| battery.state),
            Some(ChargeState::NotCharging)
        );
        let _ = std::fs::remove_dir_all(&both);
        let _ = std::fs::remove_dir_all(&one);
    }

    #[test]
    fn batteries_that_publish_only_a_percentage_are_averaged() {
        // Some firmware reports no energy at all. A coarser answer beats no answer.
        let root = power_supply(
            &[
                laptop_battery("BAT0", "80", "Discharging"),
                laptop_battery("BAT1", "20", "Discharging"),
            ],
            "averaged",
        );

        assert_eq!(read_from(&root).map(|battery| battery.percentage), Some(50));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_machine_that_reports_energy_for_only_one_battery_falls_back_to_percentages() {
        // Adding a number in microwatt-hours to one that is not is worse than the coarser answer.
        let root = energetic(&[("BAT0", 40_000, 50_000, "Discharging")], "mixed");
        let bare = root.join("BAT1");
        create_dir_all(&bare).expect("supply directory");
        write(bare.join("type"), "Battery\n").expect("type");
        write(bare.join("status"), "Discharging\n").expect("status");
        write(bare.join("capacity"), "20\n").expect("capacity");

        // 80 and 20 averaged, not 40000 of 50000.
        assert_eq!(read_from(&root).map(|battery| battery.percentage), Some(50));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_worn_battery_still_reaches_full() {
        // `energy_full` is what it holds now; `energy_full_design` is what it held when new, and
        // dividing by that would report a healthy machine as never charging past eighty.
        let root = energetic(&[("BAT0", 30_000, 30_000, "Full")], "worn");
        write(root.join("BAT0/energy_full_design"), "50000\n").expect("design");

        assert_eq!(
            read_from(&root).map(|battery| battery.percentage),
            Some(100)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_battery_the_firmware_is_not_reporting_on_is_dropped_rather_than_counted_as_empty() {
        // A cell with no readable charge is not a cell at zero, and averaging it in would show a
        // fall that is not happening.
        let root = energetic(&[("BAT0", 40_000, 50_000, "Discharging")], "unreadable");
        let broken = root.join("BAT1");
        create_dir_all(&broken).expect("supply directory");
        write(broken.join("type"), "Battery\n").expect("type");
        write(broken.join("status"), "Unknown\n").expect("status");

        assert_eq!(read_from(&root).map(|battery| battery.percentage), Some(80));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Reads whatever power supplies this machine has.
    ///
    /// Asserts nothing: a desktop has no battery, which is the ordinary case this module already
    /// answers `None` for. What it proves is that the attribute names match what the kernel
    /// actually publishes — a typo in one would read as "no battery" rather than as an error.
    #[test]
    #[ignore = "live host: reads /sys/class/power_supply; cargo test -- --ignored"]
    fn reading_the_live_batteries_does_not_crash() {
        let cells = system_batteries(Path::new(POWER_SUPPLY_ROOT));
        println!("{} system batteries", cells.len());
        for cell in &cells {
            println!(
                "  {:?} {}% energy={:?}",
                cell.state, cell.percentage, cell.energy
            );
        }
        println!("combined: {:?}", read());
    }
}
