//! Fan control for ThinkPads, through the kernel's thinkpad_acpi driver.
//!
//! The driver refuses fan commands unless it was loaded with `fan_control=1`.
//! Other laptops have no common, safe way to set the fan, so they are left out.

use std::fmt;
use std::fs;
use std::path::Path;

pub const CONF_PATH: &str = "/etc/cpu-power-manager/fan.conf";
pub const SERVICE: &str = "cpu-power-manager-fan.service";
/// Turns fan control on in the driver from the next start.
pub const OPTION_PATH: &str = "/etc/modprobe.d/cpu-power-manager-fan.conf";
pub const OPTION: &str = "# Written by CPU Power Manager.\noptions thinkpad_acpi fan_control=1\n";

const FAN: &str = "/proc/acpi/ibm/fan";
const PARAMETER: &str = "/sys/module/thinkpad_acpi/parameters/fan_control";

/// At this temperature (°C) the laptop takes over, until it is below `COOL`.
pub const HOT: f64 = 90.0;
const COOL: f64 = 80.0;
/// A falling temperature has to drop this far before the fan slows down.
const SLACK: f64 = 4.0;
/// The driver takes the fan back if it hears nothing for this many seconds.
const WATCHDOG: u32 = 30;

pub const START_RANGE: (u8, u8) = (35, 75);
pub const TOP_RANGE: (u8, u8) = (50, 85);
/// Least distance between the two temperatures of a curve.
pub const CURVE_GAP: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Not a ThinkPad.
    Missing,
    /// The driver option is off.
    Off,
    /// The option is set but the driver was loaded without it.
    NeedsRestart,
    Ready,
}

pub fn support() -> Support {
    if !Path::new(FAN).exists() {
        return Support::Missing;
    }
    let on = fs::read_to_string(PARAMETER).is_ok_and(|value| value.trim() == "Y");
    if on {
        Support::Ready
    } else if Path::new(OPTION_PATH).exists() {
        Support::NeedsRestart
    } else {
        Support::Off
    }
}

/// What the driver is told. Stopping the fan is left out on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Auto,
    /// 1 to 7.
    Step(u8),
    /// As fast as it goes, above the normal top speed.
    Full,
}

impl Level {
    /// 1 to 7, and 8 for full speed. The numbers on the slider.
    pub fn from_number(number: u8) -> Option<Level> {
        match number {
            1..=7 => Some(Level::Step(number)),
            8 => Some(Level::Full),
            _ => None,
        }
    }

    pub fn number(self) -> u8 {
        match self {
            Level::Auto => 0,
            Level::Step(step) => step,
            Level::Full => 8,
        }
    }

    pub fn title(self) -> String {
        match self {
            Level::Auto => "Automatic".to_string(),
            Level::Step(step) => format!("Level {step} of 7"),
            Level::Full => "Full speed".to_string(),
        }
    }

    pub fn send(self) -> std::io::Result<()> {
        let command = match self {
            Level::Auto => "level auto".to_string(),
            Level::Step(step) => format!("level {step}"),
            Level::Full => "level full-speed".to_string(),
        };
        fs::write(FAN, command)
    }
}

/// Has the driver go back to a safe speed if the service hangs or dies.
pub fn start_watchdog() -> std::io::Result<()> {
    fs::write(FAN, format!("watchdog {WATCHDOG}"))
}

pub fn stop_watchdog() -> std::io::Result<()> {
    fs::write(FAN, "watchdog 0")
}

/// What the user picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Plan {
    #[default]
    Auto,
    Fixed(Level),
    /// Slowest below `start` °C, level 7 from `top` °C, even steps between.
    Curve { start: u8, top: u8 },
}

impl Plan {
    /// Reads the form that `Display` writes. Anything out of range is refused.
    pub fn parse(words: &[&str]) -> Option<Plan> {
        match words {
            ["auto"] => Some(Plan::Auto),
            ["fixed", number] => Level::from_number(number.parse().ok()?).map(Plan::Fixed),
            ["curve", start, top] => {
                let start: u8 = start.parse().ok()?;
                let top: u8 = top.parse().ok()?;
                let fits = (START_RANGE.0..=START_RANGE.1).contains(&start)
                    && (TOP_RANGE.0..=TOP_RANGE.1).contains(&top)
                    && top >= start + CURVE_GAP;
                fits.then_some(Plan::Curve { start, top })
            }
            _ => None,
        }
    }

    fn from_conf(text: &str) -> Plan {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .find_map(|line| Plan::parse(&line.split_whitespace().collect::<Vec<_>>()))
            .unwrap_or_default()
    }

    pub fn load() -> Plan {
        fs::read_to_string(CONF_PATH)
            .map(|text| Plan::from_conf(&text))
            .unwrap_or_default()
    }

    pub fn to_conf(self) -> String {
        format!("# Written by CPU Power Manager.\n{self}\n")
    }

    pub fn summary(self) -> String {
        match self {
            Plan::Auto => "The laptop controls the fan".to_string(),
            Plan::Fixed(level) => format!("Fixed: {}", level.title()),
            Plan::Curve { start, top } => format!("Speeds up from {start} °C to {top} °C"),
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Plan::Auto => write!(f, "auto"),
            Plan::Fixed(level) => write!(f, "fixed {}", level.number()),
            Plan::Curve { start, top } => write!(f, "curve {start} {top}"),
        }
    }
}

/// Decides the fan level from the temperature.
pub struct Controller {
    plan: Plan,
    level: Level,
    hot: bool,
}

impl Controller {
    pub fn new(plan: Plan) -> Controller {
        Controller {
            plan,
            level: Level::Auto,
            hot: false,
        }
    }

    pub fn step(&mut self, temp: Option<f64>) -> Level {
        self.level = match temp {
            Some(temp) => self.decide(temp),
            // Never run the fan by hand without knowing the temperature.
            None => Level::Auto,
        };
        self.level
    }

    fn decide(&mut self, temp: f64) -> Level {
        if temp >= HOT {
            self.hot = true;
        } else if temp < COOL {
            self.hot = false;
        }
        let wanted = match self.plan {
            Plan::Auto => Level::Auto,
            Plan::Fixed(level) => level,
            Plan::Curve { start, top } => {
                let now = curve(temp, start, top);
                match self.level {
                    Level::Step(before) if now < before => {
                        Level::Step(curve(temp + SLACK, start, top).min(before))
                    }
                    _ => Level::Step(now),
                }
            }
        };
        // Handing over would slow a fan that is already at the top.
        if self.hot && wanted.number() < 7 {
            Level::Auto
        } else {
            wanted
        }
    }
}

fn curve(temp: f64, start: u8, top: u8) -> u8 {
    let (start, top) = (f64::from(start), f64::from(top));
    let share = ((temp - start) / (top - start)).clamp(0.0, 1.0);
    1 + (share * 6.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_survive_the_config_file() {
        for plan in [
            Plan::Auto,
            Plan::Fixed(Level::Step(1)),
            Plan::Fixed(Level::Step(7)),
            Plan::Fixed(Level::Full),
            Plan::Curve { start: 50, top: 80 },
        ] {
            assert_eq!(Plan::from_conf(&plan.to_conf()), plan);
        }
        assert_eq!(Plan::from_conf("nonsense\n"), Plan::Auto);
    }

    #[test]
    fn unsafe_plans_are_refused() {
        for bad in [
            &["fixed", "0"][..],
            &["fixed", "9"],
            &["fixed", "-1"],
            &["fixed"],
            &["curve", "50", "95"],
            &["curve", "20", "60"],
            &["curve", "70", "70"],
            &["curve", "50"],
            &["off"],
            &[],
        ] {
            assert_eq!(Plan::parse(bad), None, "accepted {bad:?}");
        }
    }

    #[test]
    fn curve_follows_the_temperature() {
        let mut fan = Controller::new(Plan::Curve { start: 50, top: 80 });
        assert_eq!(fan.step(Some(30.0)), Level::Step(1));
        assert_eq!(fan.step(Some(65.0)), Level::Step(4));
        assert_eq!(fan.step(Some(80.0)), Level::Step(7));
        // Stays at the top above the limit too.
        assert_eq!(fan.step(Some(95.0)), Level::Step(7));
    }

    #[test]
    fn small_drops_do_not_change_the_speed() {
        let mut fan = Controller::new(Plan::Curve { start: 50, top: 80 });
        assert_eq!(fan.step(Some(65.0)), Level::Step(4));
        assert_eq!(fan.step(Some(62.0)), Level::Step(4));
        assert_eq!(fan.step(Some(55.0)), Level::Step(3));
        assert_eq!(fan.step(Some(40.0)), Level::Step(1));
    }

    #[test]
    fn a_hot_cpu_gets_the_fan_back_to_automatic() {
        let mut fan = Controller::new(Plan::Fixed(Level::Step(2)));
        assert_eq!(fan.step(Some(70.0)), Level::Step(2));
        assert_eq!(fan.step(Some(90.0)), Level::Auto);
        assert_eq!(fan.step(Some(85.0)), Level::Auto);
        assert_eq!(fan.step(Some(79.0)), Level::Step(2));
    }

    #[test]
    fn no_temperature_means_automatic() {
        let mut fan = Controller::new(Plan::Fixed(Level::Full));
        assert_eq!(fan.step(None), Level::Auto);
    }
}
