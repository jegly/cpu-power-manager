//! Glass mode: the window lets the desktop show through a little. The idea and the
//! default strength come from Notas. GNOME doesn't blur what is behind a window, so
//! text gets hard to read if the window is too clear.

use cpm::tray::config_dir;
use std::fmt;
use std::fs;
use std::io;
use std::path::PathBuf;

/// How solid the window can be, in percent. The same range is in window.ui.
const OPACITY: std::ops::RangeInclusive<u8> = 30..=100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glass {
    pub on: bool,
    pub opacity: u8,
}

impl Default for Glass {
    fn default() -> Glass {
        Glass { on: true, opacity: 78 }
    }
}

impl Glass {
    pub fn load() -> Glass {
        let text = path().and_then(|path| fs::read_to_string(path).ok());
        Glass::parse(&text.unwrap_or_default())
    }

    /// Anything missing or wrong keeps its default.
    fn parse(text: &str) -> Glass {
        let mut glass = Glass::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("glass", value)) => glass.on = value != "off",
                Some(("opacity", value)) => {
                    if let Some(value) = value.parse::<u8>().ok().filter(|value| OPACITY.contains(value)) {
                        glass.opacity = value;
                    }
                }
                _ => {}
            }
        }
        glass
    }

    pub fn save(self) -> io::Result<()> {
        let path = path().ok_or(io::ErrorKind::NotFound)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, self.to_string())
    }

    /// The part of the style that depends on the opacity. The rest is in style.css.
    pub fn css(self) -> String {
        let alpha = f64::from(self.opacity) / 100.0;
        format!("window.glassy {{ background-color: alpha(@window_bg_color, {alpha:.2}); }}")
    }
}

impl fmt::Display for Glass {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let on = if self.on { "on" } else { "off" };
        write!(f, "glass={on}\nopacity={}\n", self.opacity)
    }
}

fn path() -> Option<PathBuf> {
    Some(config_dir()?.join("cpu-power-manager/appearance"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_by_default() {
        assert_eq!(Glass::parse(""), Glass { on: true, opacity: 78 });
    }

    #[test]
    fn saved_choices_come_back() {
        let glass = Glass { on: false, opacity: 90 };
        assert_eq!(Glass::parse(&glass.to_string()), glass);
    }

    #[test]
    fn bad_values_keep_the_default() {
        for text in ["opacity=5", "opacity=101", "opacity=-1", "opacity=clear", "glass"] {
            assert_eq!(Glass::parse(text), Glass::default(), "{text}");
        }
    }

    #[test]
    fn css_uses_a_decimal_point() {
        let css = Glass { on: true, opacity: 80 }.css();
        assert!(css.contains("alpha(@window_bg_color, 0.80)"), "{css}");
    }
}
