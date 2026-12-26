//! Turns the app's modes into TLP settings.
//!
//! Everything the app changes lives in one file, `CONF_PATH`. The choices are
//! stored in it as `#@ key=value` comments, followed by the TLP settings made
//! from them. TLP reads the settings, the app reads the comments.

use crate::sys::Hardware;

pub const CONF_PATH: &str = "/etc/tlp.d/90-cpu-power-manager.conf";
pub const TLP_CONF: &str = "/etc/tlp.conf";
pub const TLP_PATHS: [&str; 2] = ["/usr/sbin/tlp", "/usr/bin/tlp"];
pub const HELPER: &str = "/usr/libexec/cpu-power-manager-helper";

/// Lowest charge limit that can be set, in percent.
pub const CHARGE_MIN: u8 = 60;

const STATE_PREFIX: &str = "#@ ";

/// The TLP program, if it is installed.
pub fn tlp_binary() -> Option<&'static str> {
    TLP_PATHS
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
}

/// Which power source a setting belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Battery,
    Ac,
}

impl Source {
    pub const ALL: [Source; 2] = [Source::Battery, Source::Ac];

    pub fn key(self) -> &'static str {
        match self {
            Source::Battery => "battery",
            Source::Ac => "ac",
        }
    }

    pub fn parse(text: &str) -> Option<Source> {
        Source::ALL.into_iter().find(|source| source.key() == text)
    }

    fn index(self) -> usize {
        match self {
            Source::Battery => 0,
            Source::Ac => 1,
        }
    }

    fn tlp_suffix(self) -> &'static str {
        match self {
            Source::Battery => "BAT",
            Source::Ac => "AC",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Performance,
    Balanced,
    Saver,
    Max,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Performance, Mode::Balanced, Mode::Saver, Mode::Max];

    pub fn key(self) -> &'static str {
        match self {
            Mode::Performance => "performance",
            Mode::Balanced => "balanced",
            Mode::Saver => "saver",
            Mode::Max => "max",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Mode::Performance => "Performance",
            Mode::Balanced => "Balanced",
            Mode::Saver => "Power Saver",
            Mode::Max => "Longest Battery",
        }
    }

    pub fn parse(text: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|mode| mode.key() == text)
    }

    /// One line on what the mode does on this computer.
    pub fn summary(self, hw: &Hardware) -> &'static str {
        match (self, hw.intel_pstate) {
            (Mode::Performance, _) => "Full speed. Device power saving is off.",
            (Mode::Balanced, _) => "Full speed when needed, with TLP's standard power saving.",
            (Mode::Saver, true) => {
                "Caps the CPU at 60 % and lets idle devices sleep. Fine for everyday work."
            }
            (Mode::Saver, false) => {
                "Turns CPU boost off and lets idle devices sleep. Fine for everyday work."
            }
            (Mode::Max, true) => {
                "Caps the CPU at 40 % and uses the deepest device sleep. Noticeably slower."
            }
            (Mode::Max, false) => {
                "Turns CPU boost off and uses the deepest device sleep. Noticeably slower."
            }
        }
    }
}

pub struct Choice {
    pub value: &'static str,
    pub label: &'static str,
}

/// A setting that can override what the mode picks.
pub struct Tuning {
    pub key: &'static str,
    /// The first choice always means "leave it to the mode".
    pub choices: &'static [Choice],
}

const FROM_MODE: Choice = Choice {
    value: "auto",
    label: "Set by mode",
};

const TURBO: usize = 0;
const CPU_LIMIT: usize = 1;
const WIFI: usize = 2;
const DEVICES: usize = 3;
const PCIE: usize = 4;
pub const TUNING_COUNT: usize = 5;

pub static TUNINGS: [Tuning; TUNING_COUNT] = [
    Tuning {
        key: "turbo",
        choices: &[
            FROM_MODE,
            Choice { value: "on", label: "Allowed" },
            Choice { value: "off", label: "Off" },
        ],
    },
    Tuning {
        key: "cpu_limit",
        choices: &[
            FROM_MODE,
            Choice { value: "100", label: "No limit" },
            Choice { value: "80", label: "80 %" },
            Choice { value: "60", label: "60 %" },
            Choice { value: "50", label: "50 %" },
            Choice { value: "40", label: "40 %" },
            Choice { value: "30", label: "30 %" },
        ],
    },
    Tuning {
        key: "wifi",
        choices: &[
            FROM_MODE,
            Choice { value: "on", label: "On" },
            Choice { value: "off", label: "Off" },
        ],
    },
    Tuning {
        key: "devices",
        choices: &[
            FROM_MODE,
            Choice { value: "on", label: "On" },
            Choice { value: "off", label: "Off" },
        ],
    },
    Tuning {
        key: "pcie",
        choices: &[
            FROM_MODE,
            Choice { value: "default", label: "Firmware default" },
            Choice { value: "powersave", label: "Power saving" },
            Choice { value: "powersupersave", label: "Deepest sleep" },
        ],
    },
];

/// Everything the user can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    modes: [Mode; 2],
    /// Index into `Tuning::choices`, per source.
    tunings: [[usize; TUNING_COUNT]; 2],
    /// Stop charging at this percentage. `None` leaves the firmware alone.
    pub charge_stop: Option<u8>,
}

impl Default for State {
    fn default() -> Self {
        State {
            modes: [Mode::Saver, Mode::Balanced],
            tunings: [[0; TUNING_COUNT]; 2],
            charge_stop: None,
        }
    }
}

impl State {
    pub fn mode(&self, source: Source) -> Mode {
        self.modes[source.index()]
    }

    pub fn set_mode(&mut self, source: Source, mode: Mode) {
        self.modes[source.index()] = mode;
    }

    pub fn tuning(&self, source: Source, tuning: usize) -> usize {
        self.tunings[source.index()][tuning]
    }

    /// Ignores choices that don't exist.
    pub fn set_tuning(&mut self, source: Source, tuning: usize, choice: usize) {
        if tuning < TUNING_COUNT && choice < TUNINGS[tuning].choices.len() {
            self.tunings[source.index()][tuning] = choice;
        }
    }

    /// Sets one `key` to `value`. Only known keys and values are accepted: this
    /// is what keeps the root helper from writing anything else.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        if key == "charge.stop" {
            let stop: u8 = value
                .parse()
                .map_err(|_| format!("'{value}' is not a percentage"))?;
            if !(CHARGE_MIN..=100).contains(&stop) {
                return Err(format!("The charge limit must be {CHARGE_MIN} to 100"));
            }
            self.charge_stop = Some(stop);
            return Ok(());
        }

        let (source, name) = key
            .split_once('.')
            .and_then(|(source, name)| Some((Source::parse(source)?, name)))
            .ok_or_else(|| format!("Unknown setting '{key}'"))?;

        if name == "mode" {
            let mode = Mode::parse(value).ok_or_else(|| format!("Unknown mode '{value}'"))?;
            self.set_mode(source, mode);
            return Ok(());
        }

        let tuning = TUNINGS
            .iter()
            .position(|tuning| tuning.key == name)
            .ok_or_else(|| format!("Unknown setting '{key}'"))?;
        let choice = TUNINGS[tuning]
            .choices
            .iter()
            .position(|choice| choice.value == value)
            .ok_or_else(|| format!("'{value}' is not a value for {key}"))?;
        self.set_tuning(source, tuning, choice);
        Ok(())
    }

    /// Sets a `key=value` pair.
    pub fn assign(&mut self, assignment: &str) -> Result<(), String> {
        let (key, value) = assignment
            .split_once('=')
            .ok_or_else(|| format!("'{assignment}' is not key=value"))?;
        self.set(key, value)
    }

    /// Every choice as `key=value`, the form `assign` reads.
    pub fn assignments(&self) -> Vec<String> {
        let mut out = Vec::new();
        for source in Source::ALL {
            out.push(format!("{}.mode={}", source.key(), self.mode(source).key()));
            for (index, tuning) in TUNINGS.iter().enumerate() {
                let choice = &tuning.choices[self.tuning(source, index)];
                out.push(format!("{}.{}={}", source.key(), tuning.key, choice.value));
            }
        }
        if let Some(stop) = self.charge_stop {
            out.push(format!("charge.stop={stop}"));
        }
        out
    }

    /// Reads the choices back out of the config file. `None` if it holds none.
    pub fn from_conf(text: &str) -> Option<State> {
        let mut state = State::default();
        let mut found = false;
        for line in text.lines() {
            if let Some(assignment) = line.strip_prefix(STATE_PREFIX) {
                found |= state.assign(assignment.trim()).is_ok();
            }
        }
        found.then_some(state)
    }

    /// The saved choices, or `None` if the app hasn't been used yet.
    pub fn load() -> Option<State> {
        State::from_conf(&std::fs::read_to_string(CONF_PATH).ok()?)
    }

    /// The whole config file.
    pub fn to_conf(&self, hw: &Hardware) -> String {
        let mut out = String::from(
            "# Written by CPU Power Manager. Changes made here are overwritten.\n\
             # Put your own TLP settings in /etc/tlp.conf, which has the last word.\n\n",
        );
        for assignment in self.assignments() {
            out.push_str(&format!("{STATE_PREFIX}{assignment}\n"));
        }
        for source in Source::ALL {
            out.push('\n');
            for (name, value) in self.tlp_settings(source, hw) {
                out.push_str(&format!("{name}_ON_{}={value}\n", source.tlp_suffix()));
            }
        }
        if let (Some(stop), true) = (self.charge_stop, hw.charge_limit) {
            // TLP wants both values. Laptops with only a stop value ignore the start.
            out.push_str(&format!(
                "\nSTART_CHARGE_THRESH_BAT0={}\nSTOP_CHARGE_THRESH_BAT0={stop}\n",
                stop - 5
            ));
        }
        out
    }

    /// TLP settings for one source, without the `_ON_AC` / `_ON_BAT` ending.
    ///
    /// Both sources always set the same names. TLP leaves a setting alone when it
    /// has no value, so a cap set only for battery would stay on after plugging in.
    fn tlp_settings(&self, source: Source, hw: &Hardware) -> Vec<(&'static str, String)> {
        let mode = self.mode(source);
        let on_battery = source == Source::Battery;
        let chosen = |tuning: usize| -> Option<&'static str> {
            match self.tuning(source, tuning) {
                0 => None,
                choice => Some(TUNINGS[tuning].choices[choice].value),
            }
        };
        let mut out: Vec<(&'static str, String)> = Vec::new();

        if let Some(governor) = governor_for(mode, &hw.governors) {
            out.push(("CPU_SCALING_GOVERNOR", governor.to_string()));
        }

        if hw.epp {
            let policy = match (mode, on_battery) {
                (Mode::Performance, _) => "performance",
                (Mode::Balanced, false) => "balance_performance",
                (Mode::Balanced, true) => "balance_power",
                (Mode::Saver | Mode::Max, _) => "power",
            };
            out.push(("CPU_ENERGY_PERF_POLICY", policy.to_string()));
        }

        // Intel gets a percentage cap and keeps turbo. Without turbo, a laptop chip
        // drops to its base clock, which firmware can set as low as 800 MHz.
        let boost = match chosen(TURBO) {
            Some("on") => true,
            Some(_) => false,
            None => hw.intel_pstate || matches!(mode, Mode::Performance | Mode::Balanced),
        };
        out.push(("CPU_BOOST", if boost { "1" } else { "0" }.to_string()));

        if hw.intel_pstate {
            let limit = chosen(CPU_LIMIT).unwrap_or(match mode {
                Mode::Performance | Mode::Balanced => "100",
                Mode::Saver => "60",
                Mode::Max => "40",
            });
            out.push(("CPU_MAX_PERF", limit.to_string()));
            let dynamic = if mode == Mode::Performance { "1" } else { "0" };
            out.push(("CPU_HWP_DYN_BOOST", dynamic.to_string()));
        }

        let wanted: &[&str] = match mode {
            Mode::Performance => &["performance", "balanced-performance", "balanced"],
            Mode::Balanced => &["balanced"],
            Mode::Saver | Mode::Max => &["low-power", "quiet", "cool", "balanced"],
        };
        if let Some(profile) = wanted
            .iter()
            .find(|name| hw.platform_profiles.iter().any(|have| have == *name))
        {
            out.push(("PLATFORM_PROFILE", profile.to_string()));
        }

        let saving = match mode {
            Mode::Performance => false,
            Mode::Balanced => on_battery,
            Mode::Saver | Mode::Max => true,
        };
        let wifi = chosen(WIFI).unwrap_or(if saving { "on" } else { "off" });
        out.push(("WIFI_PWR", wifi.to_string()));

        // TLP's "auto" lets idle devices sleep, "on" keeps them awake.
        let devices_sleep = match chosen(DEVICES) {
            Some(value) => value == "on",
            None => saving,
        };
        let runtime = if devices_sleep { "auto" } else { "on" };
        out.push(("RUNTIME_PM", runtime.to_string()));
        out.push(("AHCI_RUNTIME_PM", runtime.to_string()));

        let aspm = chosen(PCIE).unwrap_or(match mode {
            Mode::Performance | Mode::Balanced => "default",
            Mode::Saver => "powersave",
            Mode::Max => "powersupersave",
        });
        out.push(("PCIE_ASPM", aspm.to_string()));

        // Dims the panel and shifts its colours, so only the last mode goes high.
        let abm = match mode {
            Mode::Performance | Mode::Balanced => "0",
            Mode::Saver => "1",
            Mode::Max => "3",
        };
        out.push(("AMDGPU_ABM_LEVEL", abm.to_string()));

        out
    }
}

/// The governor for a mode, or `None` if the CPU offers no suitable one.
fn governor_for(mode: Mode, available: &[String]) -> Option<&'static str> {
    let has = |name: &str| available.iter().any(|governor| governor == name);
    if has("schedutil") || has("ondemand") {
        if mode == Mode::Performance && has("performance") {
            return Some("performance");
        }
        return Some(if has("schedutil") { "schedutil" } else { "ondemand" });
    }
    // The CPU picks its own speed here (intel_pstate, amd-pstate-epp). "powersave"
    // is the normal governor and the energy preference does the steering.
    has("powersave").then_some("powersave")
}

/// Settings in /etc/tlp.conf that win over the ones the app writes.
pub fn overridden(conf: &str, tlp_conf: &str) -> Vec<String> {
    let names = |text: &str| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .map(|(name, _)| name.trim_end_matches('+').trim().to_string())
            .collect()
    };
    let ours = names(conf);
    names(tlp_conf)
        .into_iter()
        .filter(|name| ours.contains(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn thinkpad() -> Hardware {
        Hardware {
            intel_pstate: true,
            governors: strings(&["performance", "powersave"]),
            epp: true,
            platform_profiles: strings(&["low-power", "balanced", "performance"]),
            charge_limit: true,
        }
    }

    fn old_amd() -> Hardware {
        Hardware {
            intel_pstate: false,
            governors: strings(&["conservative", "ondemand", "powersave", "performance", "schedutil"]),
            epp: false,
            platform_profiles: Vec::new(),
            charge_limit: false,
        }
    }

    #[test]
    fn state_survives_the_config_file() {
        let mut state = State::default();
        for assignment in [
            "battery.mode=max",
            "ac.mode=performance",
            "battery.turbo=off",
            "ac.pcie=powersave",
            "battery.cpu_limit=50",
            "charge.stop=80",
        ] {
            state.assign(assignment).unwrap();
        }
        assert_eq!(State::from_conf(&state.to_conf(&thinkpad())), Some(state));
    }

    #[test]
    fn a_file_without_choices_is_not_a_state() {
        assert_eq!(State::from_conf(""), None);
        assert_eq!(State::from_conf("CPU_BOOST_ON_AC=1\n# note\n"), None);
    }

    #[test]
    fn unknown_input_is_refused() {
        let mut state = State::default();
        for bad in [
            "",
            "battery",
            "battery.mode",
            "battery.mode=turbo",
            "usb.mode=saver",
            "battery.wifi=on\nTLP_ENABLE=0",
            "battery.cpu_limit=5",
            "TLP_ENABLE=0",
            "charge.stop=59",
            "charge.stop=101",
            "charge.stop=-1",
            "charge.stop=80 ",
        ] {
            assert!(state.assign(bad).is_err(), "accepted {bad:?}");
        }
        assert_eq!(state, State::default());
    }

    #[test]
    fn intel_saver_caps_the_cpu_and_keeps_turbo() {
        let conf = State::default().to_conf(&thinkpad());
        for line in [
            "CPU_SCALING_GOVERNOR_ON_BAT=powersave",
            "CPU_ENERGY_PERF_POLICY_ON_BAT=power",
            "CPU_BOOST_ON_BAT=1",
            "CPU_MAX_PERF_ON_BAT=60",
            "CPU_MAX_PERF_ON_AC=100",
            "PLATFORM_PROFILE_ON_BAT=low-power",
            "PLATFORM_PROFILE_ON_AC=balanced",
            "RUNTIME_PM_ON_BAT=auto",
            "RUNTIME_PM_ON_AC=on",
        ] {
            assert!(conf.lines().any(|have| have == line), "{line} missing in\n{conf}");
        }
        assert!(!conf.contains("CHARGE_THRESH"));
    }

    #[test]
    fn other_cpus_turn_boost_off_and_never_pin_the_lowest_clock() {
        let conf = State::default().to_conf(&old_amd());
        assert!(conf.contains("CPU_BOOST_ON_BAT=0\n"));
        assert!(conf.contains("CPU_BOOST_ON_AC=1\n"));
        assert!(conf.contains("CPU_SCALING_GOVERNOR_ON_BAT=schedutil\n"));
        for absent in ["CPU_MAX_PERF", "ENERGY_PERF", "PLATFORM_PROFILE"] {
            assert!(!conf.contains(absent), "{absent} should not be set");
        }
    }

    #[test]
    fn both_sources_set_the_same_names() {
        for hw in [thinkpad(), old_amd()] {
            for battery in Mode::ALL {
                for ac in Mode::ALL {
                    let mut state = State::default();
                    state.set_mode(Source::Battery, battery);
                    state.set_mode(Source::Ac, ac);
                    let names = |source| -> Vec<&'static str> {
                        state
                            .tlp_settings(source, &hw)
                            .into_iter()
                            .map(|(name, _)| name)
                            .collect()
                    };
                    assert_eq!(names(Source::Battery), names(Source::Ac));
                }
            }
        }
    }

    #[test]
    fn overrides_beat_the_mode() {
        let mut state = State::default();
        for assignment in ["battery.turbo=off", "battery.devices=off", "battery.wifi=off"] {
            state.assign(assignment).unwrap();
        }
        let conf = state.to_conf(&thinkpad());
        assert!(conf.contains("CPU_BOOST_ON_BAT=0\n"));
        assert!(conf.contains("RUNTIME_PM_ON_BAT=on\n"));
        assert!(conf.contains("WIFI_PWR_ON_BAT=off\n"));
    }

    #[test]
    fn charge_limit_writes_both_values() {
        let mut state = State::default();
        state.assign("charge.stop=80").unwrap();
        let conf = state.to_conf(&thinkpad());
        assert!(conf.contains("START_CHARGE_THRESH_BAT0=75\nSTOP_CHARGE_THRESH_BAT0=80\n"));
        assert!(!state.to_conf(&old_amd()).contains("CHARGE_THRESH"));
    }

    #[test]
    fn finds_settings_that_tlp_conf_overrides() {
        let ours = State::default().to_conf(&thinkpad());
        let theirs = "#CPU_BOOST_ON_AC=1\nCPU_BOOST_ON_BAT=0\nUSB_AUTOSUSPEND=0\n";
        assert_eq!(overridden(&ours, theirs), vec!["CPU_BOOST_ON_BAT".to_string()]);
    }
}
