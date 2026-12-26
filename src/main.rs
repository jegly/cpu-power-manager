mod glass;
mod ui;

use adw::prelude::*;
use cpm::client;
use cpm::fan::{self, Plan, Support};
use cpm::sys::Sys;
use cpm::tlp::{self, Mode, Source, State};
use gtk::{gio, glib};
use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;

pub const APP_ID: &str = "com.cpupowermanager.App";

const PAGES: [&str; 5] = ["power", "battery", "monitor", "fan", "tuning"];

const USAGE: &str = "Usage:
  cpu-power-manager                        Open the window
  cpu-power-manager --page <name>          Open it on one of its pages:
                                           power, battery, monitor, fan, tuning
  cpu-power-manager --quit                 Close the window. Power settings stay on
  cpu-power-manager status                 Show modes, battery and active settings
  cpu-power-manager set <battery|ac> <performance|balanced|saver|max>
  cpu-power-manager fan auto               Let the laptop control the fan
  cpu-power-manager fan fixed <1-8>        1 is slowest, 8 is full speed
  cpu-power-manager fan curve <start> <top>  Speed up between two temperatures (°C)
  cpu-power-manager --version
  cpu-power-manager --help";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] => open_window(None),
        ["--page", page] if PAGES.contains(page) => open_window(Some(page)),
        ["--quit"] => close_window(),
        // Version 1 started itself like this at login. TLP does that job now.
        ["--minimized" | "-m"] => ExitCode::SUCCESS,
        ["status"] => {
            print_status();
            ExitCode::SUCCESS
        }
        ["set", source, mode] => set_mode(source, mode),
        ["fan", plan @ ..] => set_fan(plan),
        ["--version" | "-V" | "version"] => {
            println!("CPU Power Manager {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

fn open_window(page: Option<&str>) -> ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    // Keeps the window's state alive for as long as the app runs.
    let ui: Rc<RefCell<Option<Rc<ui::Ui>>>> = Rc::default();

    let slot = Rc::clone(&ui);
    let first_page = page.unwrap_or("power").to_string();
    app.connect_activate(move |app| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.present();
            return;
        }
        let ui = ui::Ui::new(app);
        ui.show_page(&first_page);
        ui.present();
        *slot.borrow_mut() = Some(ui);
    });

    let slot = Rc::clone(&ui);
    let show_page = gio::ActionEntry::builder("show-page")
        .parameter_type(Some(&String::static_variant_type()))
        .activate(move |_: &adw::Application, _, page| {
            let page = page.and_then(|page| page.get::<String>());
            if let (Some(ui), Some(page)) = (slot.borrow().as_ref(), page) {
                ui.show_page(&page);
            }
        })
        .build();
    app.add_action_entries([
        show_page,
        action("show-config", &ui, |ui| ui.show_config()),
        action("reset", &ui, |ui| ui.reset()),
        action("about", &ui, |ui| ui.show_about()),
        gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| app.quit())
            .build(),
    ]);
    app.set_accels_for_action("window.close", &["<Control>q"]);

    // With a window already open, that one has to change page.
    if let Some(page) = page {
        if app.register(gio::Cancellable::NONE).is_ok() && app.is_remote() {
            app.activate_action("show-page", Some(&page.to_variant()));
        }
    }

    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Closes the window if one is open, without the message about settings.
fn close_window() -> ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        // Only looks for a running app, never becomes one.
        .flags(gio::ApplicationFlags::IS_LAUNCHER)
        .build();
    if app.register(gio::Cancellable::NONE).is_ok() && app.is_remote() {
        app.activate_action("quit", None);
        if let Some(bus) = app.dbus_connection() {
            // Without this the program could end before the request is sent.
            let _ = bus.flush_sync(gio::Cancellable::NONE);
        }
    }
    ExitCode::SUCCESS
}

/// A menu action that works on the window.
fn action(
    name: &str,
    ui: &Rc<RefCell<Option<Rc<ui::Ui>>>>,
    run: fn(&Rc<ui::Ui>),
) -> gio::ActionEntry<adw::Application> {
    let ui = Rc::clone(ui);
    gio::ActionEntry::builder(name)
        .activate(move |_: &adw::Application, _, _| {
            if let Some(ui) = ui.borrow().as_ref() {
                run(ui);
            }
        })
        .build()
}

fn set_mode(source: &str, mode: &str) -> ExitCode {
    let (Some(source), Some(mode)) = (Source::parse(source), Mode::parse(mode)) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let args = ["set-mode", source.key(), mode.key()].map(String::from);
    change(&args, &format!("{}: {}", source_title(source), mode.title()))
}

fn set_fan(words: &[&str]) -> ExitCode {
    let Some(plan) = Plan::parse(words) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let args: Vec<String> = format!("fan {plan}").split_whitespace().map(String::from).collect();
    change(&args, &plan.summary())
}

/// Runs the helper and prints how it went.
fn change(args: &[String], done: &str) -> ExitCode {
    match client::run_helper(args) {
        Ok(()) => {
            println!("{done}");
            return ExitCode::SUCCESS;
        }
        Err(client::Error::Cancelled) => eprintln!("Cancelled"),
        Err(client::Error::Failed(message)) => eprintln!("{message}"),
    }
    ExitCode::FAILURE
}

fn source_title(source: Source) -> &'static str {
    match source {
        Source::Battery => "On battery",
        Source::Ac => "Plugged in",
    }
}

fn print_status() {
    let sys = Sys::new();
    let line = |name: &str, value: &str| println!("{name:<20}{value}");

    let tlp = if tlp::tlp_binary().is_some() { "installed" } else { "not installed" };
    line("TLP", tlp);
    line("Power source", if sys.on_ac() { "plugged in" } else { "battery" });
    let state = State::load();
    for source in Source::ALL {
        let mode = state.as_ref().map_or("TLP default", |state| state.mode(source).title());
        line(source_title(source), mode);
    }

    if let Some(battery) = sys.battery() {
        let status = battery.status.to_lowercase();
        line("Battery", &format!("{} %, {status}", battery.percent));
        if let Some(watts) = battery.watts {
            line("Battery power", &format!("{watts:.1} W"));
        }
        if let Some(health) = battery.health() {
            line("Battery health", &format!("{health:.0} %"));
        }
    }

    line("CPU", &sys.cpu_model());
    if let Some(temp) = sys.cpu_temp() {
        line("CPU temperature", &format!("{temp:.0} °C"));
    }
    match (fan::support(), sys.fan_rpm()) {
        (Support::Ready, Some(rpm)) => {
            line("Fan", &format!("{rpm} rpm. {}", Plan::load().summary()));
        }
        (_, Some(rpm)) => line("Fan", &format!("{rpm} rpm")),
        _ => {}
    }
    let active = sys.active();
    let limit = active.cpu_limit.map(|percent| format!("{percent} %"));
    let turbo = active.turbo.map(|on| if on { "allowed" } else { "off" }.to_string());
    for (name, value) in [
        ("Platform profile", active.platform_profile),
        ("Energy preference", active.preference),
        ("CPU limit", limit),
        ("Turbo boost", turbo),
        ("Governor", active.governor),
    ] {
        if let Some(value) = value {
            line(name, &value);
        }
    }
}
