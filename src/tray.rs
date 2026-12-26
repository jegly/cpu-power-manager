//! Switches the top bar icon on and off, and talks to it while it runs.
//!
//! The icon is its own small program, `cpu-power-manager-tray`. It listens on a
//! socket that only this user can reach.

use std::fs;
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;

const PROGRAM: &str = "cpu-power-manager-tray";

/// Sent over the socket.
pub const QUIT: u8 = b'q';
pub const REFRESH: u8 = b'r';

const AUTOSTART: &str = "[Desktop Entry]
Type=Application
Name=CPU Power Manager Icon
Comment=Power modes in the top bar
Exec=cpu-power-manager-tray
Icon=com.cpupowermanager.App
NoDisplay=true
";

pub fn socket_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(dir).join("cpu-power-manager-tray.sock"))
}

/// The user's config folder, usually ~/.config.
pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
}

fn autostart_path() -> Option<PathBuf> {
    Some(config_dir()?.join("autostart/cpu-power-manager-tray.desktop"))
}

pub fn is_enabled() -> bool {
    autostart_path().is_some_and(|path| path.exists())
}

/// Starts the icon now and at every login, or stops both.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let path = autostart_path().ok_or(io::ErrorKind::NotFound)?;
    if enabled {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, AUTOSTART)?;
        start()?;
    } else {
        fs::remove_file(&path)?;
        send(QUIT);
    }
    Ok(())
}

/// Starts the icon. It exits by itself if it is already running.
pub fn start() -> io::Result<()> {
    let mut child = Command::new(PROGRAM).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Does nothing if the icon isn't running.
pub fn send(message: u8) {
    if let Some(mut stream) = socket_path().and_then(|path| UnixStream::connect(path).ok()) {
        let _ = stream.write_all(&[message]);
    }
}
