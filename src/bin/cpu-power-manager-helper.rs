//! The only part that runs as root, started through pkexec.
//!
//! It takes a few fixed commands. Every value is checked against the lists in
//! `cpm::tlp` and `cpm::fan`; nothing from the caller is copied into a file or onto
//! a command line.

use cpm::fan::{self, Controller, Level, Plan, Support};
use cpm::sys::{Hardware, Sys};
use cpm::tlp::{self, Mode, Source, State};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

const USAGE: &str = "Usage:
  cpu-power-manager-helper set-mode <battery|ac> <performance|balanced|saver|max>
  cpu-power-manager-helper apply <key=value>...
  cpu-power-manager-helper full-charge
  cpu-power-manager-helper reset
  cpu-power-manager-helper fan <auto | fixed <1-8> | curve <start> <top>>
  cpu-power-manager-helper fan-enable
  cpu-power-manager-helper fan-service   (run by systemd)
  cpu-power-manager-helper fan-release   (run by systemd)
  cpu-power-manager-helper render [key=value]...   (prints the config, changes nothing)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    let hw = Sys::new().hardware();
    match args {
        ["set-mode", source, mode] => {
            let source = Source::parse(source).ok_or(USAGE)?;
            let mode = Mode::parse(mode).ok_or(USAGE)?;
            let mut state = State::load().unwrap_or_default();
            state.set_mode(source, mode);
            save(&state, &hw)?;
            run_tlp("start")
        }
        ["apply", assignments @ ..] if !assignments.is_empty() => {
            let mut state = State::load().unwrap_or_default();
            for assignment in assignments {
                state.assign(assignment)?;
            }
            save(&state, &hw)?;
            run_tlp("start")
        }
        ["full-charge"] => run_tlp("fullcharge"),
        ["reset"] => reset(&hw),
        ["fan", plan @ ..] => set_fan(Plan::parse(plan).ok_or(USAGE)?),
        ["fan-enable"] => replace_file(fan::OPTION_PATH, fan::OPTION),
        ["fan-service"] => run_fan(),
        ["fan-release"] => release_fan(),
        ["render", assignments @ ..] => {
            let mut state = State::default();
            for assignment in assignments {
                state.assign(assignment)?;
            }
            print!("{}", state.to_conf(&hw));
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

/// Goes back to TLP's own defaults.
fn reset(hw: &Hardware) -> Result<(), String> {
    let Some(old) = State::load() else {
        return Ok(());
    };
    // TLP doesn't undo a setting that loses its value, so lift the caps first.
    let mut neutral = State::default();
    neutral.set_mode(Source::Battery, Mode::Balanced);
    neutral.charge_stop = old.charge_stop.map(|_| 100);
    save(&neutral, hw)?;
    run_tlp("start")?;
    match fs::remove_file(tlp::CONF_PATH) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(format!("Could not remove {}: {error}", tlp::CONF_PATH));
        }
        _ => {}
    }
    run_tlp("start")
}

fn save(state: &State, hw: &Hardware) -> Result<(), String> {
    replace_file(tlp::CONF_PATH, &state.to_conf(hw))
}

/// Replaces a file in one step, so nothing ever reads half of it.
fn replace_file(path: &str, text: &str) -> Result<(), String> {
    let path = Path::new(path);
    let temp = path.with_extension("tmp");
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut file = fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(fs::Permissions::from_mode(0o644))?;
        file.sync_all()?;
        fs::rename(&temp, path)
    };
    write().map_err(|error| {
        let _ = fs::remove_file(&temp);
        let hint = match error.kind() {
            // Root is only refused when the folder is locked or read-only.
            ErrorKind::PermissionDenied => ". Is the folder locked (chattr +i)?",
            _ => "",
        };
        format!("Could not write {}: {error}{hint}", path.display())
    })
}

/// Saves the fan plan and starts or stops the service that carries it out.
fn set_fan(plan: Plan) -> Result<(), String> {
    if fan::support() != Support::Ready {
        return Err("Fan control is not switched on".to_string());
    }
    if plan == Plan::Auto {
        // Stopping the service hands the fan back, see its ExecStopPost.
        systemctl("stop")?;
        return match fs::remove_file(fan::CONF_PATH) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(format!("Could not remove {}: {error}", fan::CONF_PATH))
            }
            _ => Ok(()),
        };
    }
    replace_file(fan::CONF_PATH, &plan.to_conf())?;
    systemctl("restart")
}

/// Keeps the fan at the planned speed until the service is stopped.
fn run_fan() -> Result<(), String> {
    let plan = Plan::load();
    if plan == Plan::Auto {
        return Ok(());
    }
    let failed = |error: std::io::Error| format!("The fan did not take the command: {error}");
    fan::start_watchdog().map_err(failed)?;
    let mut sys = Sys::new();
    let mut controller = Controller::new(plan);
    let mut sent = None;
    let mut quiet_rounds = 0;
    loop {
        let temp = sys.cpu_temp();
        if temp.is_none() {
            // The sensor may show up later than this service at startup.
            sys = Sys::new();
        }
        let level = controller.step(temp);
        // Repeated now and then: the watchdog wants to hear from us, and the
        // firmware may have changed the speed, for example after sleep.
        if sent != Some(level) || quiet_rounds >= 4 {
            level.send().map_err(failed)?;
            sent = Some(level);
            quiet_rounds = 0;
        } else {
            quiet_rounds += 1;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Gives the fan back to the laptop.
fn release_fan() -> Result<(), String> {
    let released = Level::Auto.send();
    let _ = fan::stop_watchdog();
    released.map_err(|error| format!("Could not set the fan to automatic: {error}"))
}

fn systemctl(command: &str) -> Result<(), String> {
    run_command("/usr/bin/systemctl", &[command, fan::SERVICE]).map_err(|message| {
        format!("The fan service did not {command}: {message}")
    })
}

fn run_tlp(command: &str) -> Result<(), String> {
    let tlp = tlp::tlp_binary().ok_or("TLP is not installed")?;
    run_command(tlp, &[command]).map_err(|message| format!("TLP reported a problem: {message}"))
}

/// Runs a program with a clean environment. The error is what it printed.
fn run_command(program: &str, args: &[&str]) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let mut message = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if message.is_empty() {
        message = String::from_utf8_lossy(&output.stdout).trim().to_string();
    }
    Err(message)
}
