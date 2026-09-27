//! Which network interface carries this machine's traffic, and how much of it is moving.
//!
//! The active interface comes from the kernel routing table rather than from a network manager.
//! The default route is the answer to "where does traffic actually go", which is the question a
//! throughput module is asking — and reading it needs no daemon, so the module keeps working on a
//! machine that manages its network some other way.
//!
//! Byte counters are cumulative, like the CPU's. A single reading says nothing; only the movement
//! between two samples is a rate, which is why nothing here reports a throughput until it has
//! seen the interface twice.

use std::fs::read_to_string;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PROC_ROUTE: &str = "/proc/net/route";
const SYS_CLASS_NET: &str = "/sys/class/net";

/// The routing-table flag that marks a usable route. A route without it is configured but not
/// carrying anything, and picking one would name an interface that moves no bytes.
const RTF_UP: u32 = 0x0001;

/// Bytes moved in each direction, per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Throughput {
    pub received: u64,
    pub transmitted: u64,
}

/// Cumulative byte counters for one interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counters {
    received: u64,
    transmitted: u64,
}

/// The interface carrying the default route, or `None` when nothing is routed anywhere.
///
/// A machine with no default route has no internet path, whatever else is configured, so there is
/// no interface a throughput module should be reporting on.
pub(crate) fn parse_default_interface(route_table: &str) -> Option<String> {
    route_table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let interface = fields.next()?;
            let destination = fields.next()?;
            let _gateway = fields.next()?;
            let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
            // An all-zero destination is the default route by definition.
            (destination == "00000000" && flags & RTF_UP != 0).then(|| interface.to_owned())
        })
        .next()
}

/// A per-second rate from two cumulative readings.
///
/// Counters that went backwards — an interface reset, a driver reload — produce nothing rather
/// than an enormous spike, for the same reason the CPU refuses a negative interval.
fn rate(previous: u64, current: u64, elapsed: Duration) -> Option<u64> {
    let moved = current.checked_sub(previous)?;
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return None;
    }
    Some((moved as f64 / seconds) as u64)
}

/// Formats a rate the way a bar module states it.
///
/// The unit changes with the magnitude so the field stays short, and only the largest unit gets a
/// decimal: `900 KiB/s` and `1.2 MiB/s` are both four characters of information, while
/// `921600 B/s` is a number nobody reads at a glance.
pub(crate) fn format_rate(bytes_per_second: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    if bytes_per_second < KIB {
        format!("{bytes_per_second} B/s")
    } else if bytes_per_second < MIB {
        format!("{} KiB/s", bytes_per_second / KIB)
    } else {
        format!("{:.1} MiB/s", bytes_per_second as f64 / MIB as f64)
    }
}

/// The active interface and its throughput, sampled between calls.
#[derive(Debug, Default)]
pub(crate) struct NetworkTraffic {
    interface: Option<String>,
    previous: Option<Counters>,
    sampled_at: Option<Duration>,
    throughput: Throughput,
}

impl NetworkTraffic {
    pub(crate) fn interface(&self) -> Option<&str> {
        self.interface.as_deref()
    }

    pub(crate) const fn throughput(&self) -> Throughput {
        self.throughput
    }

    /// Reads the routing table and the active interface's counters.
    pub(crate) fn sample(&mut self) -> bool {
        let route_table = read_to_string(PROC_ROUTE).unwrap_or_default();
        let interface = parse_default_interface(&route_table);
        let counters = interface
            .as_deref()
            .and_then(|name| read_counters(Path::new(SYS_CLASS_NET), name));
        // Timestamp the actual reading, never the timer's requested interval. BOOTTIME includes
        // suspend: the first resumed rate is the average across that gap, not an awake-time spike.
        self.observe(interface, counters, super::timer::boot_elapsed())
    }

    /// Pairs counters with their observation time. A missing, equal or regressing timestamp
    /// establishes a new baseline without a rate, just like a counter/interface discontinuity.
    fn observe(
        &mut self,
        interface: Option<String>,
        counters: Option<Counters>,
        now: Option<Duration>,
    ) -> bool {
        let elapsed = now
            .zip(self.sampled_at)
            .and_then(|(now, previous)| now.checked_sub(previous))
            .unwrap_or_default();
        self.sampled_at = now;
        self.adopt(interface, counters, elapsed)
    }

    /// Folds one sample in. Returns whether anything the bar draws actually changed.
    fn adopt(
        &mut self,
        interface: Option<String>,
        counters: Option<Counters>,
        elapsed: Duration,
    ) -> bool {
        // A changed interface invalidates the baseline entirely: the difference between two
        // interfaces' lifetime counters is not a rate, it is a meaningless large number.
        if interface != self.interface {
            self.interface = interface;
            self.previous = counters;
            self.throughput = Throughput::default();
            // Always a redraw: the module names its interface, so the name changing is itself a
            // visible change even when both readings happen to be zero.
            return true;
        }

        let Some(current) = counters else {
            self.previous = None;
            let changed = self.throughput != Throughput::default();
            self.throughput = Throughput::default();
            return changed;
        };

        let next = self
            .previous
            .and_then(|previous| {
                Some(Throughput {
                    received: rate(previous.received, current.received, elapsed)?,
                    transmitted: rate(previous.transmitted, current.transmitted, elapsed)?,
                })
            })
            .unwrap_or_default();
        self.previous = Some(current);

        if next == self.throughput {
            return false;
        }
        self.throughput = next;
        true
    }
}

/// Reads one interface's cumulative counters from its sysfs statistics directory.
fn read_counters(root: &Path, interface: &str) -> Option<Counters> {
    // The interface name comes from the kernel's own routing table, never from a user, but it is
    // still rejected if it could escape the statistics directory it is being joined into.
    if interface.is_empty() || interface.contains('/') || interface.contains("..") {
        return None;
    }
    let statistics: PathBuf = root.join(interface).join("statistics");
    Some(Counters {
        received: read_number(&statistics.join("rx_bytes"))?,
        transmitted: read_number(&statistics.join("tx_bytes"))?,
    })
}

fn read_number(path: &Path) -> Option<u64> {
    read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe(traffic: &mut NetworkTraffic, name: &str, rx: u64, tx: u64, millis: u64) -> bool {
        traffic.observe(
            Some(name.into()),
            Some(Counters {
                received: rx,
                transmitted: tx,
            }),
            Some(Duration::from_millis(millis)),
        )
    }

    #[test]
    fn actual_observation_times_handle_early_and_delayed_ticks_without_extra_redraws() {
        let mut traffic = NetworkTraffic::default();
        observe(&mut traffic, "eth0", 10_000, 20_000, 8_000);
        assert_eq!(traffic.throughput(), Throughput::default());
        assert!(observe(&mut traffic, "eth0", 11_500, 20_750, 8_750));
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 2_000,
                transmitted: 1_000
            }
        );
        // Timer wanted one second; dispatch took two. Same rate, not twice the rate or a redraw.
        assert!(!observe(&mut traffic, "eth0", 15_500, 22_750, 10_750));
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 2_000,
                transmitted: 1_000
            }
        );
    }

    #[test]
    fn suspension_is_included_in_the_average_without_needing_logind() {
        let mut traffic = NetworkTraffic::default();
        observe(&mut traffic, "eth0", 10_000, 20_000, 1_000);
        observe(&mut traffic, "eth0", 13_600, 27_200, 3_601_000);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 1,
                transmitted: 2
            }
        );
        observe(&mut traffic, "eth0", 15_600, 28_200, 3_602_000);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 2_000,
                transmitted: 1_000
            }
        );
    }

    #[test]
    fn zero_or_regressing_observation_time_establishes_a_fresh_baseline() {
        for next_time in [1_000, 750] {
            let mut traffic = NetworkTraffic::default();
            observe(&mut traffic, "eth0", 100, 200, 1_000);
            observe(&mut traffic, "eth0", 50_000, 60_000, next_time);
            assert_eq!(traffic.throughput(), Throughput::default());
            observe(&mut traffic, "eth0", 50_750, 60_150, next_time + 750);
            assert_eq!(
                traffic.throughput(),
                Throughput {
                    received: 1_000,
                    transmitted: 200
                }
            );
        }
    }

    #[test]
    fn unavailable_clock_requires_two_new_timed_samples() {
        let mut traffic = NetworkTraffic::default();
        observe(&mut traffic, "eth0", 100, 100, 1_000);
        observe(&mut traffic, "eth0", 200, 200, 2_000);
        assert!(traffic.observe(
            Some("eth0".into()),
            Some(Counters {
                received: 300,
                transmitted: 300
            }),
            None
        ));
        assert_eq!(traffic.throughput(), Throughput::default());
        observe(&mut traffic, "eth0", 10_000, 20_000, 4_000);
        assert_eq!(traffic.throughput(), Throughput::default());
        observe(&mut traffic, "eth0", 12_000, 21_000, 6_000);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 1_000,
                transmitted: 500
            }
        );
    }

    #[test]
    fn interface_changes_and_missing_counters_cannot_bridge_timed_baselines() {
        let mut traffic = NetworkTraffic::default();
        observe(&mut traffic, "eth0", 9_000_000, 9_000_000, 1_000);
        observe(&mut traffic, "wlan0", 200, 400, 3_000);
        assert_eq!(traffic.throughput(), Throughput::default());
        observe(&mut traffic, "wlan0", 950, 1_900, 3_750);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 1_000,
                transmitted: 2_000
            }
        );
        assert!(traffic.observe(Some("wlan0".into()), None, Some(Duration::from_secs(4))));
        observe(&mut traffic, "wlan0", 100_000, 100_000, 5_000);
        assert_eq!(traffic.throughput(), Throughput::default());
        observe(&mut traffic, "wlan0", 102_000, 101_000, 7_000);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 1_000,
                transmitted: 500
            }
        );
        assert!(traffic.observe(None, None, Some(Duration::from_secs(8))));
        observe(&mut traffic, "wlan0", 200_000, 300_000, 9_000);
        assert_eq!(traffic.throughput(), Throughput::default());
    }

    #[test]
    fn one_counter_reset_resets_both_rates_then_uses_the_new_observation_time() {
        let mut traffic = NetworkTraffic::default();
        observe(&mut traffic, "eth0", 50_000, 50_000, 1_000);
        observe(&mut traffic, "eth0", 100, 51_000, 2_000);
        assert_eq!(traffic.throughput(), Throughput::default());
        observe(&mut traffic, "eth0", 2_100, 52_000, 4_000);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 1_000,
                transmitted: 500
            }
        );
    }

    const HEADER: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n";

    #[test]
    fn the_default_route_names_the_active_interface() {
        let table = format!(
            "{HEADER}\
             enp6s0\t00000000\t0101A8C0\t0003\t0\t0\t300\t00000000\n\
             docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\n"
        );

        assert_eq!(parse_default_interface(&table).as_deref(), Some("enp6s0"));
    }

    #[test]
    fn a_subnet_route_is_never_mistaken_for_the_default() {
        // `docker0` routes a subnet and carries no internet traffic. Only an all-zero destination
        // is the default route.
        let table = format!("{HEADER}docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\n");

        assert!(parse_default_interface(&table).is_none());
    }

    #[test]
    fn a_route_that_is_not_up_is_not_the_answer() {
        // Configured but down: naming it would report an interface that moves no bytes.
        let table = format!("{HEADER}wlo1\t00000000\t0101A8C0\t0002\t0\t0\t600\t00000000\n");

        assert!(parse_default_interface(&table).is_none());
    }

    #[test]
    fn a_machine_routed_nowhere_names_no_interface() {
        assert!(parse_default_interface("").is_none());
        assert!(parse_default_interface(HEADER).is_none());
        assert!(parse_default_interface("garbage\nmore garbage\n").is_none());
    }

    #[test]
    fn a_rate_is_the_movement_between_samples_not_the_total() {
        // Lifetime counters are enormous; only what moved in the interval is a rate.
        assert_eq!(
            rate(1_000_000, 1_002_048, Duration::from_secs(1)),
            Some(2_048)
        );
        assert_eq!(
            rate(1_000_000, 1_002_048, Duration::from_secs(2)),
            Some(1_024)
        );
    }

    #[test]
    fn counters_going_backwards_produce_nothing_rather_than_a_spike() {
        // An interface reset or a driver reload rewinds the counter. Reporting the difference as
        // traffic would draw a burst that never happened.
        assert!(rate(1_000_000, 5, Duration::from_secs(1)).is_none());
        assert!(rate(0, 100, Duration::ZERO).is_none());
    }

    #[test]
    fn a_rate_is_stated_in_the_largest_unit_that_keeps_it_short() {
        assert_eq!(format_rate(0), "0 B/s");
        assert_eq!(format_rate(999), "999 B/s");
        assert_eq!(format_rate(1024), "1 KiB/s");
        assert_eq!(format_rate(921_600), "900 KiB/s");
        assert_eq!(format_rate(1024 * 1024), "1.0 MiB/s");
        assert_eq!(format_rate(12 * 1024 * 1024 / 10), "1.2 MiB/s");
    }

    #[test]
    fn the_first_sample_of_an_interface_reports_no_traffic() {
        let mut traffic = NetworkTraffic::default();

        traffic.adopt(
            Some("enp6s0".into()),
            Some(Counters {
                received: 1_000,
                transmitted: 500,
            }),
            Duration::from_secs(1),
        );

        // A rate needs an interval, and only one reading exists.
        assert_eq!(traffic.throughput(), Throughput::default());
        assert_eq!(traffic.interface(), Some("enp6s0"));
    }

    #[test]
    fn the_second_sample_measures_the_interval() {
        let mut traffic = NetworkTraffic::default();
        let at = |received, transmitted| {
            Some(Counters {
                received,
                transmitted,
            })
        };
        traffic.adopt(
            Some("enp6s0".into()),
            at(1_000, 500),
            Duration::from_secs(1),
        );

        let changed = traffic.adopt(
            Some("enp6s0".into()),
            at(3_048, 1_524),
            Duration::from_secs(1),
        );

        assert!(changed);
        assert_eq!(
            traffic.throughput(),
            Throughput {
                received: 2_048,
                transmitted: 1_024
            }
        );
    }

    #[test]
    fn switching_interface_discards_the_baseline_rather_than_subtracting_across_it() {
        let mut traffic = NetworkTraffic::default();
        let at = |received, transmitted| {
            Some(Counters {
                received,
                transmitted,
            })
        };
        traffic.adopt(
            Some("enp6s0".into()),
            at(9_000_000, 500),
            Duration::from_secs(1),
        );
        traffic.adopt(
            Some("enp6s0".into()),
            at(9_002_048, 1_524),
            Duration::from_secs(1),
        );

        // Roaming to wifi: the two interfaces' lifetime counters are unrelated, and subtracting
        // one from the other would draw a gigabyte-per-second burst.
        traffic.adopt(Some("wlo1".into()), at(4_000, 100), Duration::from_secs(1));

        assert_eq!(traffic.throughput(), Throughput::default());
        assert_eq!(traffic.interface(), Some("wlo1"));
    }

    #[test]
    fn losing_the_route_clears_the_reading() {
        let mut traffic = NetworkTraffic::default();
        let at = |received, transmitted| {
            Some(Counters {
                received,
                transmitted,
            })
        };
        traffic.adopt(
            Some("enp6s0".into()),
            at(1_000, 500),
            Duration::from_secs(1),
        );
        traffic.adopt(
            Some("enp6s0".into()),
            at(3_048, 1_524),
            Duration::from_secs(1),
        );

        traffic.adopt(None, None, Duration::from_secs(1));

        assert_eq!(traffic.interface(), None);
        assert_eq!(traffic.throughput(), Throughput::default());
    }

    #[test]
    fn an_interface_name_that_could_escape_its_directory_is_refused() {
        // The name comes from the kernel's own table, but joining it into a path unchecked is the
        // kind of thing that stops being true later.
        assert!(read_counters(Path::new("/sys/class/net"), "../../etc").is_none());
        assert!(read_counters(Path::new("/sys/class/net"), "a/b").is_none());
        assert!(read_counters(Path::new("/sys/class/net"), "").is_none());
    }
}
