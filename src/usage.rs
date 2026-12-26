//! Remembers how much power the laptop draws in each battery mode, to estimate how
//! long the battery would last in it.
//!
//! The numbers come from this laptop's own use while the window or the top bar icon
//! is open. They stay in a small file in the user's state folder.

use crate::sys::Battery;
use crate::tlp::Mode;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Measured time needed before an estimate is shown.
const ENOUGH: f64 = 5.0 * 60.0;
/// Older use counts for at most this long, so the average follows changed habits.
const MEMORY: f64 = 4.0 * 3600.0;
/// Seconds of readings collected before they are written.
const BATCH: f64 = 30.0;
/// A longer gap between readings means nobody was measuring.
const GAP: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Average {
    watts: f64,
    seconds: f64,
}

/// The average draw of each mode, in the order of `Mode::ALL`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage([Average; Mode::ALL.len()]);

impl Usage {
    pub fn load() -> Usage {
        path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|text| Usage::parse(&text))
            .unwrap_or_default()
    }

    fn save(&self) -> std::io::Result<()> {
        let path = path().ok_or(std::io::ErrorKind::NotFound)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, self.to_text())
    }

    fn parse(text: &str) -> Usage {
        let mut usage = Usage::default();
        for line in text.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [mode, watts, seconds] = words[..] else {
                continue;
            };
            let index = Mode::ALL.iter().position(|known| known.key() == mode);
            let numbers = (watts.parse::<f64>(), seconds.parse::<f64>());
            if let (Some(index), (Ok(watts), Ok(seconds))) = (index, numbers) {
                usage.0[index] = Average { watts, seconds };
            }
        }
        usage
    }

    fn to_text(&self) -> String {
        Mode::ALL
            .iter()
            .zip(&self.0)
            .filter(|(_, average)| average.seconds > 0.0)
            .map(|(mode, average)| {
                format!("{} {:.2} {:.0}\n", mode.key(), average.watts, average.seconds)
            })
            .collect()
    }

    fn add(&mut self, mode: Mode, watts: f64, seconds: f64) {
        let Some(index) = Mode::ALL.iter().position(|known| *known == mode) else {
            return;
        };
        let average = &mut self.0[index];
        let before = average.seconds.min(MEMORY);
        average.watts = (average.watts * before + watts * seconds) / (before + seconds);
        average.seconds = before + seconds;
    }

    /// Hours the battery's current charge would last in `mode`. `None` until the mode
    /// has been used on battery for long enough.
    pub fn hours(&self, mode: Mode, battery: &Battery) -> Option<f64> {
        let index = Mode::ALL.iter().position(|known| *known == mode)?;
        let average = self.0[index];
        if average.seconds < ENOUGH || average.watts < 0.1 {
            return None;
        }
        Some(battery.energy_now? / average.watts)
    }
}

/// Collects readings and writes them to the file now and then.
#[derive(Default)]
pub struct Recorder {
    last: Option<Instant>,
    mode: Option<Mode>,
    watt_seconds: f64,
    seconds: f64,
}

impl Recorder {
    /// Call this with every new battery reading. `mode` is the battery mode in use.
    pub fn record(&mut self, battery: &Battery, mode: Option<Mode>) {
        let now = Instant::now();
        let since = self.last.replace(now).map(|last| now.duration_since(last));
        if mode != self.mode || !battery.is_discharging() {
            self.write();
            self.mode = mode;
            return;
        }
        if let (Some(_), Some(since), Some(watts)) = (mode, since, battery.watts) {
            if since <= GAP && watts > 0.1 {
                self.watt_seconds += watts * since.as_secs_f64();
                self.seconds += since.as_secs_f64();
            }
        }
        if self.seconds >= BATCH {
            self.write();
        }
    }

    fn write(&mut self) {
        if let (Some(mode), true) = (self.mode, self.seconds > 0.0) {
            // Read again first: the window and the icon can both be measuring.
            let mut usage = Usage::load();
            usage.add(mode, self.watt_seconds / self.seconds, self.seconds);
            if let Err(error) = usage.save() {
                eprintln!("Could not save the power measurements: {error}");
            }
        }
        self.watt_seconds = 0.0;
        self.seconds = 0.0;
    }
}

fn path() -> Option<PathBuf> {
    Some(state_dir()?.join("usage"))
}

/// Where the app keeps its own notes for this user.
pub fn state_dir() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("cpu-power-manager"))
}

/// An estimate in words, rounded to 10 minutes because it is no more exact than that.
pub fn about(hours: f64) -> String {
    let minutes = ((hours * 6.0).round() as u32).max(1) * 10;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("About {minutes} min"),
        (hours, 0) => format!("About {hours} h"),
        (hours, minutes) => format!("About {hours} h {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery(energy: f64) -> Battery {
        Battery {
            energy_now: Some(energy),
            ..Battery::default()
        }
    }

    #[test]
    fn needs_five_minutes_before_it_estimates() {
        let mut usage = Usage::default();
        usage.add(Mode::Saver, 8.0, 200.0);
        assert_eq!(usage.hours(Mode::Saver, &battery(40.0)), None);
        usage.add(Mode::Saver, 8.0, 200.0);
        assert_eq!(usage.hours(Mode::Saver, &battery(40.0)), Some(5.0));
        assert_eq!(usage.hours(Mode::Max, &battery(40.0)), None);
    }

    #[test]
    fn averages_over_time_and_forgets_old_use() {
        let mut usage = Usage::default();
        usage.add(Mode::Balanced, 10.0, 600.0);
        usage.add(Mode::Balanced, 20.0, 600.0);
        assert_eq!(usage.hours(Mode::Balanced, &battery(30.0)), Some(2.0));
        usage.add(Mode::Balanced, 15.0, 1_000_000.0);
        usage.add(Mode::Balanced, 5.0, MEMORY);
        assert_eq!(usage.hours(Mode::Balanced, &battery(30.0)), Some(3.0));
    }

    #[test]
    fn survives_the_file() {
        let mut usage = Usage::default();
        usage.add(Mode::Max, 4.5, 900.0);
        assert_eq!(Usage::parse(&usage.to_text()), usage);
        assert_eq!(Usage::parse("max lots 3\nnonsense\n"), Usage::default());
    }

    #[test]
    fn rounds_to_ten_minutes() {
        assert_eq!(about(5.02), "About 5 h");
        assert_eq!(about(4.68), "About 4 h 40 min");
        assert_eq!(about(0.5), "About 30 min");
        assert_eq!(about(0.01), "About 10 min");
    }
}
