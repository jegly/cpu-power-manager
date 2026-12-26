//! Reads CPU, battery and sensor values from /sys and /proc. Needs no privileges.

use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

const CPU: &str = "sys/devices/system/cpu";
const POLICY: &str = "sys/devices/system/cpu/cpufreq/policy0";
const SUPPLIES: &str = "sys/class/power_supply";

/// What this computer supports. Decides which TLP settings make sense.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hardware {
    pub intel_pstate: bool,
    pub governors: Vec<String>,
    /// The CPU takes an energy/performance preference.
    pub epp: bool,
    pub platform_profiles: Vec<String>,
    /// The battery has a charge limit in percent.
    pub charge_limit: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: u32,
    pub status: String,
    /// Watts going in or out.
    pub watts: Option<f64>,
    /// Watt-hours.
    pub energy_now: Option<f64>,
    pub energy_full: Option<f64>,
    pub energy_design: Option<f64>,
    pub cycles: Option<u32>,
    pub charge_stop: Option<u32>,
}

impl Battery {
    pub fn is_discharging(&self) -> bool {
        self.status == "Discharging"
    }

    pub fn is_charging(&self) -> bool {
        self.status == "Charging"
    }

    /// Capacity left compared to new, in percent.
    pub fn health(&self) -> Option<f64> {
        let design = self.energy_design.filter(|design| *design > 0.0)?;
        Some(self.energy_full? / design * 100.0)
    }

    /// Hours until empty or full at `watts`.
    pub fn hours_left(&self, watts: f64) -> Option<f64> {
        if watts < 0.1 {
            return None;
        }
        let now = self.energy_now?;
        if self.is_discharging() {
            Some(now / watts)
        } else if self.is_charging() {
            let target = self.energy_full? * f64::from(self.charge_stop.unwrap_or(100)) / 100.0;
            Some((target - now).max(0.0) / watts)
        } else {
            None
        }
    }
}

/// The settings the kernel is using right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Active {
    pub governor: Option<String>,
    pub preference: Option<String>,
    pub turbo: Option<bool>,
    pub cpu_limit: Option<u32>,
    pub platform_profile: Option<String>,
}

pub struct Sys {
    root: PathBuf,
    cpu_temp: Option<PathBuf>,
    fan: Option<PathBuf>,
}

impl Default for Sys {
    fn default() -> Self {
        Sys::new()
    }
}

impl Sys {
    pub fn new() -> Sys {
        Sys::at("/")
    }

    /// Reads below `root` instead of `/`, for tests.
    pub fn at(root: impl Into<PathBuf>) -> Sys {
        let mut sys = Sys {
            root: root.into(),
            cpu_temp: None,
            fan: None,
        };
        sys.find_sensors();
        sys
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn text(&self, path: &str) -> Option<String> {
        read(&self.path(path))
    }

    fn words(&self, path: &str) -> Vec<String> {
        self.text(path)
            .map(|text| text.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default()
    }

    pub fn hardware(&self) -> Hardware {
        Hardware {
            intel_pstate: self.path(CPU).join("intel_pstate/max_perf_pct").exists(),
            governors: self.words(&format!("{POLICY}/scaling_available_governors")),
            epp: self
                .path(POLICY)
                .join("energy_performance_preference")
                .exists()
                || self.path(CPU).join("cpu0/power/energy_perf_bias").exists(),
            platform_profiles: self.words("sys/firmware/acpi/platform_profile_choices"),
            charge_limit: self
                .battery_dir()
                .is_some_and(|dir| dir.join("charge_control_end_threshold").exists()),
        }
    }

    pub fn active(&self) -> Active {
        let no_turbo = self.text(&format!("{CPU}/intel_pstate/no_turbo"));
        let boost = self.text(&format!("{CPU}/cpufreq/boost"));
        Active {
            governor: self.text(&format!("{POLICY}/scaling_governor")),
            preference: self.text(&format!("{POLICY}/energy_performance_preference")),
            turbo: match no_turbo {
                Some(value) => Some(value == "0"),
                None => boost.map(|value| value == "1"),
            },
            cpu_limit: number(&self.path(CPU).join("intel_pstate/max_perf_pct")),
            platform_profile: self.text("sys/firmware/acpi/platform_profile"),
        }
    }

    pub fn cpu_model(&self) -> String {
        self.text("proc/cpuinfo")
            .and_then(|text| {
                let line = text.lines().find(|line| line.starts_with("model name"))?;
                Some(line.split_once(':')?.1.trim().to_string())
            })
            .unwrap_or_else(|| "Unknown CPU".to_string())
    }

    /// Clock the CPU falls back to without turbo, in MHz.
    pub fn base_mhz(&self) -> Option<u32> {
        let khz: u32 = number(&self.path(POLICY).join("base_frequency"))?;
        Some(khz / 1000)
    }

    /// Current clock of one CPU in MHz. `None` while it is switched off.
    pub fn cpu_mhz(&self, cpu: usize) -> Option<u32> {
        let khz: u32 = number(
            &self
                .path(CPU)
                .join(format!("cpu{cpu}/cpufreq/scaling_cur_freq")),
        )?;
        Some(khz / 1000)
    }

    pub fn cpu_temp(&self) -> Option<f64> {
        let millidegrees: f64 = number(self.cpu_temp.as_deref()?)?;
        Some(millidegrees / 1000.0)
    }

    pub fn fan_rpm(&self) -> Option<u32> {
        number(self.fan.as_deref()?)
    }

    /// Busy and total time since boot, first for all CPUs together, then for each
    /// CPU that is switched on.
    pub fn cpu_times(&self) -> (CpuTime, Vec<(usize, CpuTime)>) {
        let text = self.text("proc/stat").unwrap_or_default();
        let mut all = CpuTime::default();
        let mut each = Vec::new();
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("cpu") else {
                break;
            };
            let Some((name, values)) = rest.split_once(' ') else {
                continue;
            };
            let time = CpuTime::parse(values);
            if name.is_empty() {
                all = time;
            } else if let Ok(cpu) = name.parse() {
                each.push((cpu, time));
            }
        }
        (all, each)
    }

    /// Whether a charger is connected. Computers without a battery count as plugged in.
    pub fn on_ac(&self) -> bool {
        let mut chargers = 0;
        for dir in self.supplies() {
            let kind = read(&dir.join("type")).unwrap_or_default();
            if kind == "Mains" || kind == "USB" {
                chargers += 1;
                if read(&dir.join("online")).is_some_and(|online| online != "0") {
                    return true;
                }
            }
        }
        match self.battery() {
            Some(battery) => chargers == 0 && !battery.is_discharging(),
            None => true,
        }
    }

    pub fn battery(&self) -> Option<Battery> {
        let dir = self.battery_dir()?;
        let get = |name: &str| -> Option<f64> { number(&dir.join(name)) };
        let volts = get("voltage_now").map(|microvolts| microvolts / 1e6);
        // Batteries report either energy (µWh) or charge (µAh).
        let energy = |energy: &str, charge: &str| -> Option<f64> {
            get(energy)
                .map(|value| value / 1e6)
                .or_else(|| Some(get(charge)? / 1e6 * volts?))
        };
        let watts = get("power_now")
            .map(|microwatts| microwatts / 1e6)
            .or_else(|| Some(get("current_now")? / 1e6 * volts?));
        Some(Battery {
            percent: number(&dir.join("capacity"))?,
            status: read(&dir.join("status")).unwrap_or_default(),
            watts: watts.map(f64::abs),
            energy_now: energy("energy_now", "charge_now"),
            energy_full: energy("energy_full", "charge_full"),
            energy_design: energy("energy_full_design", "charge_full_design"),
            cycles: number(&dir.join("cycle_count")).filter(|cycles| *cycles > 0),
            charge_stop: number(&dir.join("charge_control_end_threshold")),
        })
    }

    /// The first battery that powers the computer, not one in a mouse or headset.
    fn battery_dir(&self) -> Option<PathBuf> {
        self.supplies().into_iter().find(|dir| {
            read(&dir.join("type")).as_deref() == Some("Battery")
                && read(&dir.join("scope")).as_deref() != Some("Device")
        })
    }

    fn supplies(&self) -> Vec<PathBuf> {
        list(&self.path(SUPPLIES))
    }

    fn find_sensors(&mut self) {
        let mut cpu_temp = None;
        let mut fan = None;
        for dir in list(&self.path("sys/class/hwmon")) {
            let name = read(&dir.join("name")).unwrap_or_default();
            let temp = dir.join("temp1_input");
            if ["coretemp", "k10temp", "zenpower", "cpu_thermal"].contains(&name.as_str())
                && temp.exists()
            {
                cpu_temp = Some(temp);
            }
            let input = dir.join("fan1_input");
            if fan.is_none() && input.exists() {
                fan = Some(input);
            }
        }
        if cpu_temp.is_none() {
            cpu_temp = list(&self.path("sys/class/thermal"))
                .into_iter()
                .find(|zone| {
                    read(&zone.join("type"))
                        .is_some_and(|kind| kind == "x86_pkg_temp" || kind.starts_with("cpu"))
                })
                .map(|zone| zone.join("temp"));
        }
        self.cpu_temp = cpu_temp;
        self.fan = fan;
    }
}

/// CPU time counters from /proc/stat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTime {
    busy: u64,
    total: u64,
}

impl CpuTime {
    fn parse(values: &str) -> CpuTime {
        // user nice system idle iowait irq softirq steal; guest time is already in user.
        let values: Vec<u64> = values
            .split_whitespace()
            .take(8)
            .filter_map(|value| value.parse().ok())
            .collect();
        let total: u64 = values.iter().sum();
        let idle: u64 = values.iter().skip(3).take(2).sum();
        CpuTime {
            busy: total - idle,
            total,
        }
    }

    /// Share of time spent busy since `earlier`, 0 to 1.
    pub fn usage_since(&self, earlier: &CpuTime) -> f64 {
        let total = self.total.saturating_sub(earlier.total);
        if total == 0 {
            return 0.0;
        }
        let busy = self.busy.saturating_sub(earlier.busy);
        (busy as f64 / total as f64).clamp(0.0, 1.0)
    }
}

fn read(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_string())
}

fn number<T: FromStr>(path: &Path) -> Option<T> {
    read(path)?.parse().ok()
}

/// Folder entries in name order. Empty if the folder doesn't exist.
fn list(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    entries.sort();
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up ThinkPad below the system's temp folder, removed afterwards.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str) -> Fake {
            let root = std::env::temp_dir().join(format!("cpm-{name}-{}", std::process::id()));
            Fake(root)
        }

        fn file(&self, path: &str, text: &str) -> &Fake {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
            self
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn close(value: Option<f64>, wanted: f64) {
        let value = value.expect("no value");
        assert!((value - wanted).abs() < 0.01, "{value} is not {wanted}");
    }

    #[test]
    fn reads_a_battery_that_reports_energy() {
        let fake = Fake::new("energy");
        fake.file("sys/class/power_supply/AC/type", "Mains\n")
            .file("sys/class/power_supply/AC/online", "0\n")
            .file("sys/class/power_supply/BAT0/type", "Battery\n")
            .file("sys/class/power_supply/BAT0/status", "Discharging\n")
            .file("sys/class/power_supply/BAT0/capacity", "50\n")
            .file("sys/class/power_supply/BAT0/power_now", "10000000\n")
            .file("sys/class/power_supply/BAT0/energy_now", "20000000\n")
            .file("sys/class/power_supply/BAT0/energy_full", "40000000\n")
            .file("sys/class/power_supply/BAT0/energy_full_design", "50000000\n")
            .file("sys/class/power_supply/BAT0/cycle_count", "0\n");
        let sys = Sys::at(&fake.0);
        let battery = sys.battery().unwrap();
        assert!(!sys.on_ac());
        assert_eq!(battery.percent, 50);
        assert_eq!(battery.cycles, None);
        close(battery.watts, 10.0);
        close(battery.health(), 80.0);
        close(battery.hours_left(10.0), 2.0);
        assert!(!sys.hardware().charge_limit);
    }

    #[test]
    fn reads_a_battery_that_reports_charge() {
        let fake = Fake::new("charge");
        fake.file("sys/class/power_supply/ADP1/type", "Mains")
            .file("sys/class/power_supply/ADP1/online", "1")
            .file("sys/class/power_supply/BAT1/type", "Battery")
            .file("sys/class/power_supply/BAT1/status", "Charging")
            .file("sys/class/power_supply/BAT1/capacity", "50")
            .file("sys/class/power_supply/BAT1/voltage_now", "10000000")
            .file("sys/class/power_supply/BAT1/current_now", "-2000000")
            .file("sys/class/power_supply/BAT1/charge_now", "2000000")
            .file("sys/class/power_supply/BAT1/charge_full", "4000000")
            .file("sys/class/power_supply/BAT1/charge_control_end_threshold", "80");
        let sys = Sys::at(&fake.0);
        let battery = sys.battery().unwrap();
        assert!(sys.on_ac());
        close(battery.watts, 20.0);
        // 20 Wh now, stops at 80 % of 40 Wh, charging at 20 W.
        close(battery.hours_left(20.0), 0.6);
        assert!(sys.hardware().charge_limit);
    }

    #[test]
    fn a_mouse_battery_is_not_the_laptop_battery() {
        let fake = Fake::new("mouse");
        fake.file("sys/class/power_supply/hidpp_battery_0/type", "Battery")
            .file("sys/class/power_supply/hidpp_battery_0/scope", "Device")
            .file("sys/class/power_supply/hidpp_battery_0/capacity", "10");
        let sys = Sys::at(&fake.0);
        assert_eq!(sys.battery(), None);
        assert!(sys.on_ac());
    }

    #[test]
    fn measures_cpu_usage_and_skips_cpus_that_are_off() {
        let fake = Fake::new("stat");
        fake.file(
            "proc/stat",
            "cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 50 0 50 350 50 0 0 0 0 0\ncpu2 50 0 50 350 50 0 0 0 0 0\nintr 1 2 3\n",
        );
        let (all, each) = Sys::at(&fake.0).cpu_times();
        assert_eq!(all, CpuTime { busy: 200, total: 1000 });
        assert_eq!(each.iter().map(|(cpu, _)| *cpu).collect::<Vec<_>>(), vec![0, 2]);
        let later = CpuTime { busy: 250, total: 1100 };
        close(Some(later.usage_since(&all)), 0.5);
        close(Some(all.usage_since(&all)), 0.0);
    }

    #[test]
    fn reads_intel_settings() {
        let fake = Fake::new("intel");
        fake.file("sys/devices/system/cpu/intel_pstate/max_perf_pct", "60\n")
            .file("sys/devices/system/cpu/intel_pstate/no_turbo", "0\n")
            .file("sys/devices/system/cpu/cpufreq/policy0/scaling_governor", "powersave\n")
            .file(
                "sys/devices/system/cpu/cpufreq/policy0/scaling_available_governors",
                "performance powersave \n",
            )
            .file("sys/class/hwmon/hwmon0/name", "coretemp\n")
            .file("sys/class/hwmon/hwmon0/temp1_input", "57000\n");
        let sys = Sys::at(&fake.0);
        let active = sys.active();
        assert_eq!(active.cpu_limit, Some(60));
        assert_eq!(active.turbo, Some(true));
        assert_eq!(active.governor.as_deref(), Some("powersave"));
        assert_eq!(sys.hardware().governors, vec!["performance", "powersave"]);
        assert!(sys.hardware().intel_pstate);
        close(sys.cpu_temp(), 57.0);
        assert_eq!(sys.fan_rpm(), None);
    }
}
