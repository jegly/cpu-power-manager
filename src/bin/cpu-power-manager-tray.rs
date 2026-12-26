//! The top bar icon: battery state and quick settings without opening the window.

use cpm::fan::{self, Level, Plan, Support};
use cpm::sys::Sys;
use cpm::tlp::{Mode, Source, State};
use cpm::usage::Recorder;
use cpm::{client, text, tray};
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, RadioGroup, RadioItem, StandardItem, Submenu};
use std::io::Read;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, ExitCode};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

/// How often the menu text is brought up to date.
const INTERVAL: Duration = Duration::from_secs(15);

/// Fan speeds offered in the menu. The window has all of them.
static FAN_CHOICES: [(&str, Plan); 6] = [
    ("Automatic", Plan::Auto),
    ("By temperature", Plan::Curve { start: 50, top: 80 }),
    ("Slow", Plan::Fixed(Level::Step(2))),
    ("Medium", Plan::Fixed(Level::Step(4))),
    ("Fast", Plan::Fixed(Level::Step(7))),
    ("Full speed", Plan::Fixed(Level::Full)),
];

enum Event {
    Refresh,
    Run(Vec<String>),
    Hide,
    Quit,
}

/// Everything the menu shows.
#[derive(Clone, PartialEq)]
struct Snapshot {
    on_ac: bool,
    lines: Vec<String>,
    state: Option<State>,
    fan: Support,
    plan: Plan,
}

impl Snapshot {
    fn read(sys: &Sys) -> Snapshot {
        let on_ac = sys.on_ac();
        let mut lines = Vec::new();
        if let Some(battery) = sys.battery() {
            let status = text::power_status(&battery, on_ac);
            lines.push(format!("{status}, {} %", battery.percent));
            let watts = battery.watts.filter(|watts| *watts > 0.1);
            let left = watts.and_then(|watts| battery.hours_left(watts));
            let left = text::time_left(&battery, left);
            if !left.is_empty() {
                lines.push(left);
            }
            if let Some(watts) = watts {
                lines.push(format!("{watts:.0} W"));
            }
        }
        let mut cpu = Vec::new();
        if let Some(temp) = sys.cpu_temp() {
            cpu.push(format!("{temp:.0} °C"));
        }
        if let Some(rpm) = sys.fan_rpm() {
            // Rounded, so the menu isn't rebuilt for every small change.
            cpu.push(format!("fan {} rpm", (rpm + 50) / 100 * 100));
        }
        if !cpu.is_empty() {
            lines.push(cpu.join(", "));
        }
        Snapshot {
            on_ac,
            lines,
            state: State::load(),
            fan: fan::support(),
            plan: Plan::load(),
        }
    }

    fn mode(&self, source: Source) -> Option<Mode> {
        self.state.as_ref().map(|state| state.mode(source))
    }
}

struct Icon {
    now: Snapshot,
    events: Sender<Event>,
}

impl Icon {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn modes(&self, source: Source) -> MenuItem<Self> {
        let current = self.now.mode(source);
        let selected = Mode::ALL.iter().position(|mode| Some(*mode) == current);
        radio(
            Mode::ALL.iter().map(|mode| mode.title()),
            selected,
            move |icon: &mut Icon, index| {
                if let Some(mode) = Mode::ALL.get(index) {
                    let args = ["set-mode", source.key(), mode.key()];
                    icon.send(Event::Run(args.map(String::from).to_vec()));
                }
            },
        )
    }

    /// What the Fan entry opens. `None` where there is no fan to control.
    fn fan_menu(&self) -> Option<MenuItem<Self>> {
        let entry = match self.now.fan {
            Support::Missing => return None,
            Support::Off => StandardItem {
                label: "Turn On Fan Control…".into(),
                activate: Box::new(|_: &mut Self, token| open_window(token, Some("fan"))),
                ..Default::default()
            }
            .into(),
            Support::NeedsRestart => note("Restart to finish turning it on"),
            Support::Ready => self.fan_choices(self.now.plan),
        };
        let menu = Submenu {
            label: "Fan".into(),
            submenu: vec![entry],
            ..Default::default()
        };
        Some(menu.into())
    }

    fn fan_choices(&self, plan: Plan) -> MenuItem<Self> {
        let selected = FAN_CHOICES.iter().position(|(_, choice)| match (choice, plan) {
            // Any curve set in the window counts as "By temperature".
            (Plan::Curve { .. }, Plan::Curve { .. }) => true,
            (choice, plan) => *choice == plan,
        });
        radio(
            FAN_CHOICES.iter().map(|(label, _)| *label),
            selected,
            |icon: &mut Icon, index| {
                if let Some((_, plan)) = FAN_CHOICES.get(index) {
                    let mut args = vec!["fan".to_string()];
                    args.extend(plan.to_string().split_whitespace().map(String::from));
                    icon.send(Event::Run(args));
                }
            },
        )
    }
}

impl ksni::Tray for Icon {
    // A left click opens the menu too: that is where the quick settings are.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "cpu-power-manager".into()
    }

    fn title(&self) -> String {
        "CPU Power Manager".into()
    }

    fn icon_name(&self) -> String {
        let source = if self.now.on_ac { Source::Ac } else { Source::Battery };
        match self.now.mode(source) {
            Some(Mode::Performance) => "power-profile-performance-symbolic",
            Some(Mode::Saver | Mode::Max) => "power-profile-power-saver-symbolic",
            Some(Mode::Balanced) | None => "power-profile-balanced-symbolic",
        }
        .into()
    }

    /// Keeps waiting when the top bar isn't ready, for example right after login.
    fn tray_unavailable(&self, _reason: ksni::Error) -> bool {
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let (current, other) = if self.now.on_ac {
            (Source::Ac, Source::Battery)
        } else {
            (Source::Battery, Source::Ac)
        };
        let name = |source| match source {
            Source::Battery => "On battery",
            Source::Ac => "Plugged in",
        };

        let mut menu: Vec<MenuItem<Self>> = self.now.lines.iter().map(|line| note(line)).collect();
        menu.push(MenuItem::Separator);
        menu.push(note(&format!("{}:", name(current))));
        menu.push(self.modes(current));
        menu.push(MenuItem::Separator);
        menu.push(
            Submenu {
                label: name(other).into(),
                submenu: vec![self.modes(other)],
                ..Default::default()
            }
            .into(),
        );
        menu.extend(self.fan_menu());
        menu.push(MenuItem::Separator);
        menu.push(
            StandardItem {
                label: "Open CPU Power Manager".into(),
                activate: Box::new(|_: &mut Self, token| open_window(token, None)),
                ..Default::default()
            }
            .into(),
        );
        menu.push(
            StandardItem {
                label: "Turn Off This Icon".into(),
                activate: Box::new(|icon: &mut Self, _| icon.send(Event::Hide)),
                ..Default::default()
            }
            .into(),
        );
        menu.push(
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|icon: &mut Self, _| {
                    // The window is a program of its own.
                    let mut command = Command::new("cpu-power-manager");
                    command.arg("--quit");
                    run_in_background(command);
                    icon.send(Event::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        menu
    }
}

/// A line that can't be clicked.
fn note(label: &str) -> MenuItem<Icon> {
    StandardItem {
        label: label.into(),
        enabled: false,
        ..Default::default()
    }
    .into()
}

fn radio(
    labels: impl Iterator<Item = &'static str>,
    selected: Option<usize>,
    pick: impl Fn(&mut Icon, usize) + Send + 'static,
) -> MenuItem<Icon> {
    RadioGroup {
        // Past the end selects nothing.
        selected: selected.unwrap_or(usize::MAX),
        select: Box::new(move |icon: &mut Icon, index, _| pick(icon, index)),
        options: labels
            .map(|label| RadioItem {
                label: label.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
    .into()
}

fn open_window(token: Option<String>, page: Option<&str>) {
    let mut command = Command::new("cpu-power-manager");
    if let Some(page) = page {
        command.args(["--page", page]);
    }
    if let Some(token) = token {
        // Lets the window come to the front on Wayland.
        command.env("XDG_ACTIVATION_TOKEN", token);
    }
    run_in_background(command);
}

fn run_in_background(mut command: Command) {
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => eprintln!("Could not start {command:?}: {error}"),
    }
}

fn notify(message: &str) {
    let mut command = Command::new("notify-send");
    command.args(["--app-name=CPU Power Manager", "--icon=com.cpupowermanager.App"]);
    command.args(["CPU Power Manager", message]);
    run_in_background(command);
}

/// The socket other parts of the app use to reach this icon. `None` if another
/// icon already has it.
fn claim_socket() -> Option<std::io::Result<UnixListener>> {
    let path = tray::socket_path()?;
    if UnixStream::connect(&path).is_ok() {
        return None;
    }
    // Left over from an icon that didn't end cleanly.
    let _ = std::fs::remove_file(&path);
    Some(UnixListener::bind(path))
}

fn listen(listener: UnixListener, events: Sender<Event>) {
    for stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let event = match stream.bytes().next() {
            Some(Ok(tray::QUIT)) => Event::Quit,
            Some(Ok(tray::REFRESH)) => Event::Refresh,
            _ => continue,
        };
        if events.send(event).is_err() {
            return;
        }
    }
}

fn main() -> ExitCode {
    let listener = match claim_socket() {
        Some(Ok(listener)) => listener,
        Some(Err(error)) => {
            eprintln!("Could not open the socket: {error}");
            return ExitCode::FAILURE;
        }
        None => return ExitCode::SUCCESS,
    };
    let (events, inbox) = mpsc::channel();
    let from_socket = events.clone();
    std::thread::spawn(move || listen(listener, from_socket));

    let sys = Sys::new();
    let mut shown = Snapshot::read(&sys);
    let icon = Icon {
        now: shown.clone(),
        events,
    };
    let handle = match icon.assume_sni_available(true).spawn() {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("Could not show the icon: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut recorder = Recorder::default();
    loop {
        match inbox.recv_timeout(INTERVAL) {
            Ok(Event::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Event::Run(args)) => {
                if let Err(client::Error::Failed(message)) = client::run_helper(&args) {
                    notify(&message);
                }
            }
            Ok(Event::Hide) => {
                if let Err(error) = tray::set_enabled(false) {
                    eprintln!("Could not turn the icon off: {error}");
                }
                break;
            }
            Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = Snapshot::read(&sys);
        if let Some(battery) = sys.battery() {
            recorder.record(&battery, now.mode(Source::Battery));
        }
        if now != shown {
            shown = now.clone();
            handle.update(|icon: &mut Icon| icon.now = now);
        }
    }
    if let Some(path) = tray::socket_path() {
        let _ = std::fs::remove_file(path);
    }
    ExitCode::SUCCESS
}
