//! Where this machine's processor says how hot it is, and which of sysfs's many answers is it.
//!
//! The kernel does not offer "the CPU temperature". It offers every sensor every driver
//! registered — this machine alone shows nine hwmon entries, and only one is the processor. The
//! die's own reading is published by the CPU vendor's driver, so the driver's *name* is what
//! says whose silicon this is: `k10temp` and `zenpower` are AMD's, `coretemp` is Intel's, and
//! nothing else in the list is a processor at all. That is the whole vendor detection — no
//! CPUID, no parsing `/proc/cpuinfo` — because the driver already did it by loading.
//!
//! Within a driver, the channel label picks the reading, and the two vendors label differently:
//! AMD publishes `Tctl` (the control temperature every Zen exposes) and sometimes `Tdie` and
//! per-CCD channels; Intel publishes `Package id 0` and per-core channels. A package/control
//! reading is preferred to a core's because it is the one number that means "the processor",
//! not "one of its sixteen corners". The priority ladders follow noctalia's `cpu_temp_sensor`,
//! which validated them across both vendors; Waybar was consulted too, but it makes the user
//! configure the path and defaults to `thermal_zone0` — a zone that is often the motherboard.
//!
//! Machines whose CPU driver is neither — ARM SoCs, mostly — publish through the generic
//! thermal-zone tree instead, so that is the fallback: `cpu-thermal`, then `x86_pkg_temp`,
//! then `acpitz`, each a zone *type* naming the processor with decreasing confidence.

use std::fs::{read_dir, read_to_string};
use std::path::{Path, PathBuf};

const HWMON_ROOT: &str = "/sys/class/hwmon";
const THERMAL_ROOT: &str = "/sys/class/thermal";

/// The hottest reading this shell believes, in degrees Celsius.
///
/// A die running hotter than this has shut itself down; a sensor claiming more is broken, and a
/// broken sensor's number on the bar looks like a fire rather than like a fault.
const CEILING: i64 = 150;

/// The processor's thermometer: one sensor chosen among everything sysfs offers, kept until it
/// stops answering, and the last reading taken from it.
#[derive(Debug, Default)]
pub(crate) struct CpuThermometer {
    /// The chosen sensor's input file. Resolved on the first sample and kept — scanning is
    /// cheap but the choice must be stable, or two samples could quote two different sensors
    /// as "the" temperature. Dropped and re-resolved when a read fails, which is what a driver
    /// unloading looks like from here.
    sensor: Option<PathBuf>,
    celsius: Option<u8>,
}

impl CpuThermometer {
    /// The last sampled temperature, or nothing when no sensor on this machine names the CPU.
    pub(crate) fn celsius(&self) -> Option<u8> {
        self.celsius
    }

    /// Reads the sensor and says whether the displayed degree moved.
    pub(crate) fn sample(&mut self) -> bool {
        self.sample_under(Path::new(HWMON_ROOT), Path::new(THERMAL_ROOT))
    }

    /// A thermometer already holding a reading, for tests that wire the bar without sysfs.
    #[cfg(test)]
    pub(crate) fn holding(celsius: u8) -> Self {
        Self {
            sensor: None,
            celsius: Some(celsius),
        }
    }

    fn sample_under(&mut self, hwmon: &Path, thermal: &Path) -> bool {
        let next = self.read_or_resolve(hwmon, thermal);
        if next == self.celsius {
            return false;
        }
        self.celsius = next;
        true
    }

    fn read_or_resolve(&mut self, hwmon: &Path, thermal: &Path) -> Option<u8> {
        if let Some(path) = &self.sensor
            && let Some(value) = read_celsius(path)
        {
            return Some(value);
        }
        self.sensor = choose_sensor(hwmon, thermal);
        self.sensor.as_deref().and_then(read_celsius)
    }
}

/// The one input file that speaks for the processor, or nothing on a machine without one.
fn choose_sensor(hwmon: &Path, thermal: &Path) -> Option<PathBuf> {
    choose_cpu_hwmon(hwmon).or_else(|| choose_thermal_zone(thermal))
}

/// How strongly a hwmon driver's name says "this is the processor".
///
/// AMD before Intel not as a preference but as noctalia ranks them: on real machines only one
/// loads, and the order only decides the pathological box exposing both.
fn driver_rank(name: &str) -> Option<usize> {
    ["k10temp", "zenpower", "coretemp"]
        .iter()
        .position(|known| name.eq_ignore_ascii_case(known))
}

/// How strongly one channel's label says "the whole processor" under its own driver.
///
/// AMD's `Tctl` is the control temperature every Zen exposes; `Tdie` and the `Tccd` channels
/// exist only sometimes. Intel's `Package id 0` is the package reading over the per-core ones.
/// An unlabeled first channel outranks the partial readings on both, because drivers publish
/// their headline number first.
fn channel_rank(driver: &str, label: &str, index: u32) -> usize {
    if driver.eq_ignore_ascii_case("coretemp") {
        if label.starts_with("Package id") {
            0
        } else if index == 1 {
            1
        } else if label.starts_with("Core") {
            2
        } else {
            9
        }
    } else if label.starts_with("Tctl") {
        0
    } else if index == 1 {
        1
    } else if label.starts_with("Tdie") {
        2
    } else if label.starts_with("Core") || label.starts_with("Tccd") {
        3
    } else {
        9
    }
}

/// Every `tempN_input` under every CPU driver, ranked, best first.
fn choose_cpu_hwmon(root: &Path) -> Option<PathBuf> {
    let mut best: Option<(usize, usize, PathBuf)> = None;
    for device in sorted_directories(root) {
        let Some(name) = read_line(&device.join("name")) else {
            continue;
        };
        let Some(driver) = driver_rank(&name) else {
            continue;
        };
        for (index, input) in temperature_inputs(&device) {
            // A sensor reading zero or refusing is dead, and a dead sensor chosen now would be
            // the module's forever: the choice is kept, so it has to be of something alive.
            if read_celsius(&input).is_none() {
                continue;
            }
            let label =
                read_line(&input.with_file_name(format!("temp{index}_label"))).unwrap_or_default();
            let rank = (driver, channel_rank(&name, &label, index));
            if best.as_ref().is_none_or(|(d, c, _)| rank < (*d, *c)) {
                best = Some((rank.0, rank.1, input));
            }
        }
    }
    best.map(|(_, _, path)| path)
}

/// The generic thermal tree, for machines whose CPU driver is not a hwmon name this knows.
fn choose_thermal_zone(root: &Path) -> Option<PathBuf> {
    let mut best: Option<(usize, PathBuf)> = None;
    for zone in sorted_directories(root) {
        let Some(kind) = read_line(&zone.join("type")) else {
            continue;
        };
        let Some(rank) = ["cpu-thermal", "x86_pkg_temp", "acpitz"]
            .iter()
            .position(|known| kind == *known)
        else {
            continue;
        };
        let input = zone.join("temp");
        if read_celsius(&input).is_none() {
            continue;
        }
        if best.as_ref().is_none_or(|(held, _)| rank < *held) {
            best = Some((rank, input));
        }
    }
    best.map(|(_, path)| path)
}

/// One sensor file as whole degrees, or nothing for a reading no die could produce.
///
/// hwmon publishes millidegrees; a few thermal zones publish plain degrees. The magnitude tells
/// them apart — no processor runs at a thousand of anything — which is the same split noctalia
/// draws. Zero and below is a dead or absent sensor, not a cold machine: sysfs temperature
/// files answer zero when the reading is gone.
fn read_celsius(path: &Path) -> Option<u8> {
    let raw: i64 = read_line(path)?.parse().ok()?;
    let degrees = if raw >= 1000 { (raw + 500) / 1000 } else { raw };
    if (1..=CEILING).contains(&degrees) {
        Some(degrees as u8)
    } else {
        None
    }
}

/// A small sysfs file's one line, trimmed, or nothing.
fn read_line(path: &Path) -> Option<String> {
    let content = read_to_string(path).ok()?;
    let line = content.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_owned())
    }
}

/// Every `tempN_input` in one hwmon directory with its channel number, in name order.
fn temperature_inputs(device: &Path) -> Vec<(u32, PathBuf)> {
    let mut inputs: Vec<(u32, PathBuf)> = read_dir(device)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let index: u32 = name
                .strip_prefix("temp")?
                .strip_suffix("_input")?
                .parse()
                .ok()?;
            Some((index, entry.path()))
        })
        .collect();
    inputs.sort();
    inputs
}

/// Directory order is not promised by the kernel, and the choice must not depend on it.
fn sorted_directories(root: &Path) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    directories.sort();
    directories
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fake sysfs, built and torn down per test so the choices are provable without hardware.
    struct FakeSysfs {
        root: PathBuf,
    }

    impl FakeSysfs {
        fn new(test: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("wayface-cpu-temp-{}-{test}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("hwmon")).expect("a scratch hwmon tree");
            fs::create_dir_all(root.join("thermal")).expect("a scratch thermal tree");
            Self { root }
        }

        fn hwmon(&self) -> PathBuf {
            self.root.join("hwmon")
        }

        fn thermal(&self) -> PathBuf {
            self.root.join("thermal")
        }

        /// One hwmon device with its driver name and `(channel, label, millidegrees)` sensors.
        fn device(&self, directory: &str, name: &str, sensors: &[(u32, &str, i64)]) {
            let device = self.hwmon().join(directory);
            fs::create_dir_all(&device).expect("a device directory");
            fs::write(device.join("name"), format!("{name}\n")).expect("a driver name");
            for (index, label, raw) in sensors {
                fs::write(device.join(format!("temp{index}_input")), raw.to_string())
                    .expect("a sensor value");
                if !label.is_empty() {
                    fs::write(device.join(format!("temp{index}_label")), label)
                        .expect("a sensor label");
                }
            }
        }

        fn zone(&self, directory: &str, kind: &str, raw: i64) {
            let zone = self.thermal().join(directory);
            fs::create_dir_all(&zone).expect("a zone directory");
            fs::write(zone.join("type"), format!("{kind}\n")).expect("a zone type");
            fs::write(zone.join("temp"), raw.to_string()).expect("a zone value");
        }

        fn sample(&self, thermometer: &mut CpuThermometer) -> bool {
            thermometer.sample_under(&self.hwmon(), &self.thermal())
        }
    }

    impl Drop for FakeSysfs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// The driver's name is the vendor detection: only CPU drivers are ever candidates.
    ///
    /// This machine's own sysfs shows why it has to be: nine hwmon entries, and the other eight
    /// are NVMe drives, the wifi radio, the ethernet chip, RAM sticks and the motherboard. Any
    /// of them picked "because it was first" would put a disk's temperature on the row wearing
    /// the processor's mark.
    #[test]
    fn only_a_cpu_driver_is_ever_chosen() {
        let sysfs = FakeSysfs::new("only-cpu");
        sysfs.device("hwmon0", "nvme", &[(1, "Composite", 65_000)]);
        sysfs.device("hwmon1", "acpitz", &[(1, "", 55_000)]);
        sysfs.device("hwmon2", "coretemp", &[(1, "Package id 0", 48_000)]);

        let mut thermometer = CpuThermometer::default();
        assert!(sysfs.sample(&mut thermometer));
        assert_eq!(
            thermometer.celsius(),
            Some(48),
            "the processor, not the disk"
        );
    }

    /// On AMD the control temperature outranks the partial readings; on Intel the package does.
    ///
    /// Both ladders in one test because they are one decision: the number on the bar means "the
    /// processor", and a per-core or per-CCD channel means one corner of it.
    #[test]
    fn the_whole_processor_outranks_its_corners_on_both_vendors() {
        let amd = FakeSysfs::new("amd-ladder");
        amd.device(
            "hwmon0",
            "k10temp",
            &[
                (3, "Tccd1", 71_000),
                (2, "Tdie", 63_000),
                (1, "Tctl", 64_000),
            ],
        );
        let mut thermometer = CpuThermometer::default();
        amd.sample(&mut thermometer);
        assert_eq!(thermometer.celsius(), Some(64), "Tctl speaks for a Zen die");

        let intel = FakeSysfs::new("intel-ladder");
        intel.device(
            "hwmon0",
            "coretemp",
            &[
                (2, "Core 0", 52_000),
                (3, "Core 1", 58_000),
                (1, "Package id 0", 55_000),
            ],
        );
        let mut thermometer = CpuThermometer::default();
        intel.sample(&mut thermometer);
        assert_eq!(
            thermometer.celsius(),
            Some(55),
            "the package speaks for Intel"
        );
    }

    /// A sensor answering zero is dead, and a dead sensor must not be chosen just because its
    /// driver outranks a living one's.
    #[test]
    fn a_dead_sensor_is_passed_over_for_a_living_one() {
        let sysfs = FakeSysfs::new("dead-sensor");
        sysfs.device("hwmon0", "k10temp", &[(1, "Tctl", 0)]);
        sysfs.device("hwmon1", "coretemp", &[(1, "Package id 0", 47_000)]);

        let mut thermometer = CpuThermometer::default();
        sysfs.sample(&mut thermometer);
        assert_eq!(thermometer.celsius(), Some(47));
    }

    /// A machine without a known CPU driver falls back to the thermal tree, best zone first.
    #[test]
    fn the_thermal_tree_answers_when_no_cpu_driver_does() {
        let sysfs = FakeSysfs::new("thermal-fallback");
        sysfs.device("hwmon0", "nvme", &[(1, "", 60_000)]);
        sysfs.zone("thermal_zone0", "acpitz", 44_000);
        sysfs.zone("thermal_zone1", "x86_pkg_temp", 51_000);

        let mut thermometer = CpuThermometer::default();
        sysfs.sample(&mut thermometer);
        assert_eq!(
            thermometer.celsius(),
            Some(51),
            "the package zone outranks the motherboard's"
        );
    }

    /// Millidegrees and plain degrees are told apart by magnitude, and impossible readings are
    /// a fault, not a temperature.
    #[test]
    fn scaling_follows_the_magnitude_and_nonsense_is_refused() {
        let sysfs = FakeSysfs::new("scaling");
        sysfs.zone("thermal_zone0", "cpu-thermal", 47);
        let mut thermometer = CpuThermometer::default();
        sysfs.sample(&mut thermometer);
        assert_eq!(thermometer.celsius(), Some(47), "a zone already in degrees");

        let hot = FakeSysfs::new("nonsense");
        hot.device("hwmon0", "coretemp", &[(1, "Package id 0", 480_000)]);
        let mut thermometer = CpuThermometer::default();
        assert!(!hot.sample(&mut thermometer), "no die runs at 480");
        assert_eq!(thermometer.celsius(), None);

        // And rounding is to the nearest degree, not a truncation that reads a half low.
        let round = FakeSysfs::new("rounding");
        round.device("hwmon0", "coretemp", &[(1, "Package id 0", 48_700)]);
        let mut thermometer = CpuThermometer::default();
        round.sample(&mut thermometer);
        assert_eq!(thermometer.celsius(), Some(49));
    }

    /// The choice is kept while it answers, dropped when it stops, and the change report is of
    /// the displayed degree — a wiggle inside one degree is not a redraw.
    #[test]
    fn the_sensor_is_kept_until_it_stops_answering() {
        let sysfs = FakeSysfs::new("kept");
        sysfs.device("hwmon0", "coretemp", &[(1, "Package id 0", 48_000)]);
        let mut thermometer = CpuThermometer::default();
        assert!(sysfs.sample(&mut thermometer), "the first reading is news");
        assert!(
            !sysfs.sample(&mut thermometer),
            "the same degree again is not"
        );

        sysfs.device("hwmon0", "coretemp", &[(1, "Package id 0", 48_400)]);
        assert!(
            !sysfs.sample(&mut thermometer),
            "a wiggle inside the degree is not either"
        );

        // The driver unloads: the reading goes rather than freezing at its last value.
        fs::remove_dir_all(sysfs.hwmon().join("hwmon0")).expect("unload the driver");
        assert!(sysfs.sample(&mut thermometer), "losing the sensor is news");
        assert_eq!(thermometer.celsius(), None);

        // And a driver appearing later is found, because failure re-resolves.
        sysfs.device("hwmon1", "k10temp", &[(1, "Tctl", 61_000)]);
        assert!(sysfs.sample(&mut thermometer));
        assert_eq!(thermometer.celsius(), Some(61));
    }
}
