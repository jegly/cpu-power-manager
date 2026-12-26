//! Wording shared by the window and the top bar icon.

use crate::sys::Battery;

pub fn power_status(battery: &Battery, on_ac: bool) -> &'static str {
    match battery.status.as_str() {
        "Discharging" if on_ac => "Plugged in, but using the battery",
        "Discharging" => "On battery",
        "Charging" => "Charging",
        "Full" => "Fully charged",
        _ if on_ac => "Plugged in, not charging",
        _ => "On battery",
    }
}

/// How long the battery lasts or charges. Empty if that can't be told.
pub fn time_left(battery: &Battery, hours: Option<f64>) -> String {
    let limit = battery.charge_stop.filter(|stop| *stop < 100);
    let Some(hours) = hours.filter(|hours| *hours < 100.0) else {
        return match limit {
            Some(stop) if !battery.is_discharging() => format!("Charge limit is {stop} %"),
            _ => String::new(),
        };
    };
    let minutes = (hours * 60.0).round() as u32;
    let time = match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    };
    match limit {
        _ if battery.is_discharging() => format!("About {time} left"),
        Some(stop) => format!("About {time} until {stop} %"),
        None => format!("About {time} until full"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery(status: &str, charge_stop: Option<u32>) -> Battery {
        Battery {
            status: status.to_string(),
            charge_stop,
            ..Battery::default()
        }
    }

    #[test]
    fn says_how_long_is_left() {
        let draining = battery("Discharging", Some(80));
        assert_eq!(time_left(&draining, Some(2.5)), "About 2 h 30 min left");
        assert_eq!(time_left(&draining, None), "");
        let charging = battery("Charging", Some(80));
        assert_eq!(time_left(&charging, Some(0.5)), "About 30 min until 80 %");
        let charging = battery("Charging", Some(100));
        assert_eq!(time_left(&charging, Some(1.0)), "About 1 h 0 min until full");
        let idle = battery("Not charging", Some(80));
        assert_eq!(time_left(&idle, None), "Charge limit is 80 %");
    }
}
