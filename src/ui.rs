//! The window. Its layout is in resources/window.ui; this file fills it in.

use crate::glass::Glass;
use adw::prelude::*;
use cpm::fan::{self, Level, Plan, Support};
use cpm::sys::{Active, Battery, CpuTime, Hardware, Sys};
use cpm::text::{power_status, time_left};
use cpm::tlp::{self, Mode, Source, State, TUNINGS};
use cpm::usage::{about, state_dir, Recorder, Usage};
use cpm::{client, tray};
use gtk::{cairo, gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// Seconds between readings while the window can be seen.
const INTERVAL: u32 = 2;
/// Readings kept for the graphs: 4 minutes.
const HISTORY: usize = 120;

/// When the TLP and fan config files last changed.
type FileTimes = [Option<SystemTime>; 2];

type History = Rc<RefCell<VecDeque<f64>>>;

/// One line of the "Each CPU" list.
struct Core {
    row: adw::ActionRow,
    bar: gtk::LevelBar,
    speed: gtk::Label,
}

#[derive(Clone, Copy)]
enum FanMode {
    Auto,
    Fixed,
    Curve,
}

pub struct Ui {
    builder: gtk::Builder,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    sys: Sys,
    hw: Hardware,
    /// What is in the config file. `None` until the first mode is picked.
    saved: RefCell<Option<State>>,
    /// The fan plan in use.
    plan: Cell<Plan>,
    /// Counts changes to the fan controls, to act only on the last of a quick series.
    fan_edits: Cell<u32>,
    saved_at: Cell<FileTimes>,
    /// Set while the app itself changes the controls, so handlers stay quiet.
    updating: Cell<bool>,
    ticking: Cell<bool>,
    cores: RefCell<BTreeMap<usize, Core>>,
    last_times: RefCell<Option<(CpuTime, Vec<(usize, CpuTime)>)>>,
    /// Power draw, evened out so the time left doesn't jump around.
    smooth_watts: Cell<Option<f64>>,
    was_discharging: Cell<bool>,
    /// Measures what each battery mode draws.
    recorder: RefCell<Recorder>,
    /// Set while the message about closing is open or has been answered with Close.
    closing: Cell<bool>,
    /// Holds the see-through window colour.
    glass_css: gtk::CssProvider,
    cpu_history: History,
    power_history: History,
}

impl Ui {
    pub fn new(app: &adw::Application) -> Rc<Ui> {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("../resources/style.css"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let builder = gtk::Builder::from_string(include_str!("../resources/window.ui"));
        let window: adw::ApplicationWindow = object(&builder, "window");
        window.set_application(Some(app));
        let sys = Sys::new();
        let hw = sys.hardware();

        let ui = Rc::new(Ui {
            toasts: object(&builder, "toasts"),
            window,
            builder,
            sys,
            hw,
            saved: RefCell::new(None),
            plan: Cell::new(Plan::Auto),
            fan_edits: Cell::new(0),
            saved_at: Cell::new([None; 2]),
            updating: Cell::new(false),
            ticking: Cell::new(false),
            cores: RefCell::new(BTreeMap::new()),
            last_times: RefCell::new(None),
            smooth_watts: Cell::new(None),
            was_discharging: Cell::new(false),
            recorder: RefCell::new(Recorder::default()),
            closing: Cell::new(false),
            glass_css: gtk::CssProvider::new(),
            cpu_history: History::default(),
            power_history: History::default(),
        });
        ui.set_up();
        ui.load_saved();
        ui.start_ticking();
        ui
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Opens a page by name.
    pub fn show_page(&self, name: &str) {
        let stack: adw::ViewStack = self.get("stack");
        stack.set_visible_child_name(name);
    }

    fn get<T: IsA<glib::Object>>(&self, id: &str) -> T {
        object(&self.builder, id)
    }

    fn set_text(&self, id: &str, text: &str) {
        let label: gtk::Label = self.get(id);
        label.set_label(text);
    }

    fn show(&self, id: &str, visible: bool) {
        let widget: gtk::Widget = self.get(id);
        widget.set_visible(visible);
    }

    fn mode_button(&self, source: Source, mode: Mode) -> gtk::ToggleButton {
        self.get(&format!("{}_{}", source.key(), mode.key()))
    }

    fn tuning_row(&self, source: Source, tuning: usize) -> adw::ComboRow {
        self.get(&format!("{}_{}", source.key(), TUNINGS[tuning].key))
    }

    // Setting up

    fn set_up(self: &Rc<Self>) {
        self.set_up_modes();
        self.set_up_tuning();
        self.set_up_battery();
        self.set_up_fan();
        self.set_up_tray();
        self.set_up_closing();
        self.set_up_glass();

        let cpu_group: adw::PreferencesGroup = self.get("cpu_group");
        let model = glib::markup_escape_text(&self.sys.cpu_model());
        cpu_group.set_description(Some(&model));
        set_up_graph(&self.get("cpu_graph"), &self.cpu_history, Some(1.0));
        set_up_graph(&self.get("power_graph"), &self.power_history, None);

        let pending: adw::Banner = self.get("pending");
        let ui = Rc::downgrade(self);
        pending.connect_button_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.apply_pending();
            }
        });

        // Stop reading while nobody can see the window.
        let ui = Rc::downgrade(self);
        self.window.connect_suspended_notify(move |window| {
            if let Some(ui) = ui.upgrade() {
                if !window.is_suspended() {
                    ui.start_ticking();
                }
            }
        });
    }

    fn set_up_modes(self: &Rc<Self>) {
        for source in Source::ALL {
            for mode in Mode::ALL {
                let button = self.mode_button(source, mode);
                button.set_tooltip_text(Some(mode.summary(&self.hw)));
                let ui = Rc::downgrade(self);
                // "clicked" and not "toggled": it only fires for the user.
                button.connect_clicked(move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.pick_mode(source, mode);
                    }
                });
            }
        }
    }

    fn set_up_tuning(self: &Rc<Self>) {
        for source in Source::ALL {
            for (index, tuning) in TUNINGS.iter().enumerate() {
                let row = self.tuning_row(source, index);
                let labels: Vec<&str> = tuning.choices.iter().map(|choice| choice.label).collect();
                row.set_model(Some(&gtk::StringList::new(&labels)));
                match tuning.key {
                    "cpu_limit" => row.set_visible(self.hw.intel_pstate),
                    "turbo" => {
                        if let (true, Some(mhz)) = (self.hw.intel_pstate, self.sys.base_mhz()) {
                            row.set_subtitle(&format!(
                                "Off caps this CPU at its base speed, {mhz} MHz right now"
                            ));
                        }
                    }
                    _ => {}
                }
                let ui = Rc::downgrade(self);
                row.connect_selected_notify(move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.update_pending();
                    }
                });
            }
        }
    }

    fn set_up_battery(self: &Rc<Self>) {
        let has_battery = self.sys.battery().is_some();
        for id in ["battery_group", "health_group"] {
            self.show(id, has_battery);
        }
        self.show("charge_group", has_battery && self.hw.charge_limit);
        self.show("no_battery", !has_battery);

        let limit: adw::SwitchRow = self.get("charge_limit");
        let ui = Rc::downgrade(self);
        limit.connect_active_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.update_pending();
            }
        });
        let stop: adw::SpinRow = self.get("charge_stop");
        let ui = Rc::downgrade(self);
        stop.connect_value_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.update_pending();
            }
        });
        let full: gtk::Button = self.get("full_charge");
        let ui = Rc::downgrade(self);
        full.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.run_helper(vec!["full-charge".into()], "Charging to full");
            }
        });
    }

    fn set_up_fan(self: &Rc<Self>) {
        let page: adw::ViewStackPage = self.get("fan_page");
        page.set_visible(fan::support() != Support::Missing);

        for (id, mode) in [
            ("fan_auto", FanMode::Auto),
            ("fan_fixed", FanMode::Fixed),
            ("fan_curve", FanMode::Curve),
        ] {
            let button: gtk::ToggleButton = self.get(id);
            let ui = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.pick_plan(ui.edited_plan(mode));
                }
            });
        }

        let level: gtk::Scale = self.get("fan_level");
        let ui = Rc::downgrade(self);
        level.connect_value_changed(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.fan_edited(FanMode::Fixed);
            }
        });
        for id in ["fan_start", "fan_top"] {
            let row: adw::SpinRow = self.get(id);
            let ui = Rc::downgrade(self);
            row.connect_value_notify(move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.fan_edited(FanMode::Curve);
                }
            });
        }

        let enable: gtk::Button = self.get("fan_enable");
        let ui = Rc::downgrade(self);
        enable.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.run_helper(vec!["fan-enable".into()], "Restart to finish turning on fan control");
            }
        });
    }

    fn set_up_tray(self: &Rc<Self>) {
        let row: adw::SwitchRow = self.get("tray");
        row.set_active(tray::is_enabled());
        if tray::is_enabled() {
            // Brings the icon back after Quit.
            if let Err(error) = tray::start() {
                eprintln!("Could not start the top bar icon: {error}");
            }
        }
        let ui = Rc::downgrade(self);
        row.connect_active_notify(move |row| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            // The icon can also be switched off from its own menu.
            if row.is_active() == tray::is_enabled() {
                return;
            }
            if let Err(error) = tray::set_enabled(row.is_active()) {
                ui.toast(&format!("Could not change the icon: {error}"));
            }
        });
    }

    fn set_up_glass(self: &Rc<Self>) {
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &self.glass_css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let glass = Glass::load();
        let row: adw::ExpanderRow = self.get("glass");
        let opacity: adw::SpinRow = self.get("glass_opacity");
        row.set_enable_expansion(glass.on);
        // Switching it on also opens the row. Keep it closed at the start.
        row.set_expanded(false);
        opacity.set_value(f64::from(glass.opacity));
        self.show_glass();

        let ui = Rc::downgrade(self);
        row.connect_enable_expansion_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.glass_edited();
            }
        });
        let ui = Rc::downgrade(self);
        opacity.connect_value_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.glass_edited();
            }
        });
        let ui = Rc::downgrade(self);
        adw::StyleManager::default().connect_high_contrast_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.show_glass();
            }
        });
    }

    /// The glass mode the controls show.
    fn glass(&self) -> Glass {
        let row: adw::ExpanderRow = self.get("glass");
        let opacity: adw::SpinRow = self.get("glass_opacity");
        Glass {
            on: row.enables_expansion(),
            opacity: opacity.value().round() as u8,
        }
    }

    fn show_glass(&self) {
        let glass = self.glass();
        // High contrast is there to make text easy to read, so it wins.
        if glass.on && !adw::StyleManager::default().is_high_contrast() {
            self.glass_css.load_from_string(&glass.css());
            self.window.add_css_class("glassy");
        } else {
            self.window.remove_css_class("glassy");
        }
    }

    fn glass_edited(&self) {
        self.show_glass();
        if let Err(error) = self.glass().save() {
            self.toast(&format!("Could not save glass mode: {error}"));
        }
    }

    // Saved choices

    /// Reads the config file and shows its choices.
    fn load_saved(&self) {
        self.saved_at.set(config_changed_at());
        self.load_fan();
        let saved = State::load();
        let shown = saved.clone().unwrap_or_default();

        self.updating.set(true);
        for source in Source::ALL {
            for mode in Mode::ALL {
                let active = saved.is_some() && shown.mode(source) == mode;
                self.mode_button(source, mode).set_active(active);
            }
            self.show(&format!("{}_unset", source.key()), saved.is_none());
            for index in 0..TUNINGS.len() {
                let choice = shown.tuning(source, index);
                self.tuning_row(source, index).set_selected(choice as u32);
            }
        }
        let limit: adw::SwitchRow = self.get("charge_limit");
        let stop: adw::SpinRow = self.get("charge_stop");
        match shown.charge_stop {
            Some(percent) if percent < 100 => {
                limit.set_active(true);
                stop.set_value(f64::from(percent));
            }
            _ => limit.set_active(false),
        }
        self.updating.set(false);

        *self.saved.borrow_mut() = saved;
        self.update_pending();
        self.update_notice();
    }

    fn load_fan(&self) {
        let support = fan::support();
        let ready = support == Support::Ready;
        let plan = if ready { Plan::load() } else { Plan::Auto };
        self.plan.set(plan);

        self.updating.set(true);
        let (id, fixed, curve) = match plan {
            Plan::Auto => ("fan_auto", false, false),
            Plan::Fixed(level) => {
                let scale: gtk::Scale = self.get("fan_level");
                scale.set_value(f64::from(level.number()));
                ("fan_fixed", true, false)
            }
            Plan::Curve { start, top } => {
                let row: adw::SpinRow = self.get("fan_start");
                row.set_value(f64::from(start));
                let row: adw::SpinRow = self.get("fan_top");
                row.set_value(f64::from(top));
                ("fan_curve", false, true)
            }
        };
        let button: gtk::ToggleButton = self.get(id);
        button.set_active(true);
        self.updating.set(false);

        self.show("fan_group", ready);
        self.show("fan_fixed_group", fixed);
        self.show("fan_curve_group", curve);
        self.show("fan_off_group", !ready);
        self.show("fan_enable", support == Support::Off);
        if support == Support::NeedsRestart {
            let row: adw::ActionRow = self.get("fan_off_row");
            row.set_title("Restart to finish");
            row.set_subtitle("Fan control is ready after the next restart.");
        }
        self.set_text("fan_summary", &plan.summary());
    }

    /// The plan the fan controls show, for one of the three modes.
    fn edited_plan(&self, mode: FanMode) -> Plan {
        match mode {
            FanMode::Auto => Plan::Auto,
            FanMode::Fixed => {
                let scale: gtk::Scale = self.get("fan_level");
                let number = scale.value().round() as u8;
                Plan::Fixed(Level::from_number(number).unwrap_or(Level::Step(7)))
            }
            FanMode::Curve => {
                let start: adw::SpinRow = self.get("fan_start");
                let top: adw::SpinRow = self.get("fan_top");
                let start = start.value() as u8;
                // The two have to stay apart.
                let top = (top.value() as u8).max(start + fan::CURVE_GAP);
                Plan::Curve { start, top }
            }
        }
    }

    /// Applies a changed speed or temperature once the user stops moving it.
    fn fan_edited(self: &Rc<Self>, mode: FanMode) {
        if self.updating.get() {
            return;
        }
        let edit = self.fan_edits.get().wrapping_add(1);
        self.fan_edits.set(edit);
        let ui = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if let Some(ui) = ui.upgrade() {
                if ui.fan_edits.get() == edit {
                    ui.pick_plan(ui.edited_plan(mode));
                }
            }
        });
    }

    fn pick_plan(self: &Rc<Self>, plan: Plan) {
        if plan == self.plan.get() {
            return;
        }
        let mut args = vec!["fan".to_string()];
        args.extend(plan.to_string().split_whitespace().map(String::from));
        self.run_helper(args, &plan.summary());
    }

    /// The saved choices with the edits made on the Battery and Tuning pages.
    fn edited(&self) -> State {
        let mut state = self.saved.borrow().clone().unwrap_or_default();
        for source in Source::ALL {
            for index in 0..TUNINGS.len() {
                let selected = self.tuning_row(source, index).selected();
                state.set_tuning(source, index, selected as usize);
            }
        }
        let limit: adw::SwitchRow = self.get("charge_limit");
        let stop: adw::SpinRow = self.get("charge_stop");
        if limit.is_active() {
            state.charge_stop = Some(stop.value() as u8);
        } else if state.charge_stop.is_some() {
            // Lift a limit that was set before.
            state.charge_stop = Some(100);
        }
        state
    }

    fn update_pending(&self) {
        if self.updating.get() {
            return;
        }
        let saved = self.saved.borrow().clone().unwrap_or_default();
        let pending: adw::Banner = self.get("pending");
        pending.set_revealed(self.edited() != saved);
    }

    fn update_notice(&self) {
        let notice: adw::Banner = self.get("notice");
        if tlp::tlp_binary().is_none() {
            notice.set_title("TLP is not installed. Install the “tlp” package to use the modes.");
            notice.set_revealed(true);
            return;
        }
        let conf = std::fs::read_to_string(tlp::CONF_PATH).unwrap_or_default();
        let tlp_conf = std::fs::read_to_string(tlp::TLP_CONF).unwrap_or_default();
        let overridden = tlp::overridden(&conf, &tlp_conf);
        if !overridden.is_empty() {
            notice.set_title(&format!(
                "/etc/tlp.conf overrides these settings: {}",
                overridden.join(", ")
            ));
        }
        notice.set_revealed(!overridden.is_empty());
    }

    // Changes

    fn pick_mode(self: &Rc<Self>, source: Source, mode: Mode) {
        let current = self.saved.borrow().as_ref().map(|state| state.mode(source));
        if current == Some(mode) {
            return;
        }
        let mut state = self.edited();
        let args = if state == self.saved.borrow().clone().unwrap_or_default() {
            ["set-mode", source.key(), mode.key()].map(String::from).to_vec()
        } else {
            // Apply edits from the other pages too, or reloading would drop them.
            state.set_mode(source, mode);
            apply_args(&state)
        };
        let done = match source {
            Source::Battery => format!("{} on battery", mode.title()),
            Source::Ac => format!("{} when plugged in", mode.title()),
        };
        self.run_helper(args, &done);
    }

    fn apply_pending(self: &Rc<Self>) {
        self.run_helper(apply_args(&self.edited()), "Changes applied");
    }

    pub fn reset(self: &Rc<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("Reset to TLP Defaults?"),
            Some("This removes your modes, tuning and charge limit. Settings in /etc/tlp.conf stay."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("reset", "Reset");
        dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.choose(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |response| {
                if let (Some(ui), "reset") = (ui.upgrade(), response.as_str()) {
                    ui.run_helper(vec!["reset".into()], "Back to TLP defaults");
                }
            },
        );
    }

    /// Says what stays on when the window closes. Shown once, unless asked for again.
    fn set_up_closing(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(ui) = ui.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if ui.closing.get() || close_note_seen() {
                return glib::Propagation::Proceed;
            }
            ui.closing.set(true);
            ui.show_close_note();
            glib::Propagation::Stop
        });
    }

    fn show_close_note(self: &Rc<Self>) {
        let mut body = String::from(if self.saved.borrow().is_some() {
            "TLP keeps using your power settings with this window closed, and after a restart. \
             To undo them, choose Reset to TLP Defaults in the menu."
        } else {
            "TLP keeps saving power in the background, with its own defaults."
        });
        if tray::is_enabled() {
            body.push_str("\n\nThe top bar icon stays too. To close it, choose Quit in its menu.");
        }
        let dialog = adw::AlertDialog::new(Some("Your Power Settings Stay On"), Some(&body));
        let hide = gtk::CheckButton::builder()
            .label("Don't show this again")
            .active(true)
            .halign(gtk::Align::Center)
            .build();
        dialog.set_extra_child(Some(&hide));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("close", "Close");
        dialog.set_response_appearance("close", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("close"));
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.choose(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |response| {
                let Some(ui) = ui.upgrade() else {
                    return;
                };
                if response.as_str() != "close" {
                    ui.closing.set(false);
                    return;
                }
                if hide.is_active() {
                    remember_close_note();
                }
                // Once the message itself is gone, or older libadwaita closes that instead.
                glib::idle_add_local_once(move || ui.window.close());
            },
        );
    }

    /// Runs the root helper without blocking the window, then shows the result.
    fn run_helper(self: &Rc<Self>, args: Vec<String>, done: &str) {
        let ui = Rc::clone(self);
        let done = done.to_string();
        glib::spawn_future_local(async move {
            let content: adw::ViewStack = ui.get("stack");
            content.set_sensitive(false);
            let result = gio::spawn_blocking(move || client::run_helper(&args)).await;
            content.set_sensitive(true);
            match result {
                Ok(Ok(())) => ui.toast(&done),
                Ok(Err(client::Error::Cancelled)) => {}
                Ok(Err(client::Error::Failed(message))) => ui.toast(&message),
                Err(_) => ui.toast("Something went wrong while applying"),
            }
            ui.load_saved();
            ui.refresh();
            tray::send(tray::REFRESH);
        });
    }

    fn toast(&self, message: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(message));
        self.toasts.add_toast(toast);
    }

    // Dialogs

    pub fn show_config(&self) {
        let text = std::fs::read_to_string(tlp::CONF_PATH)
            .unwrap_or_else(|_| "Nothing here yet. Pick a mode first.".to_string());
        let label = gtk::Label::builder()
            .label(text)
            .selectable(true)
            .xalign(0.0)
            .yalign(0.0)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .css_classes(["monospace"])
            .build();
        let scroller = gtk::ScrolledWindow::builder().child(&label).build();
        let view = adw::ToolbarView::builder().content(&scroller).build();
        view.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder()
            .title(tlp::CONF_PATH)
            .content_width(560)
            .content_height(600)
            .child(&view)
            .build();
        dialog.present(Some(&self.window));
    }

    pub fn show_about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name("CPU Power Manager")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("JEGLY")
            .website("https://www.jegly.xyz")
            .issue_url("https://github.com/jegly/cpu-power-manager/issues")
            .license_type(gtk::License::MitX11)
            .comments("A front end for TLP: longer battery life with one click.")
            .build();
        about.present(Some(&self.window));
    }

    // Live values

    fn start_ticking(self: &Rc<Self>) {
        if self.ticking.replace(true) {
            return;
        }
        self.refresh();
        let ui = Rc::downgrade(self);
        glib::timeout_add_seconds_local(INTERVAL, move || {
            let Some(ui) = ui.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if ui.window.is_suspended() {
                ui.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            ui.refresh();
            glib::ControlFlow::Continue
        });
    }

    fn refresh(&self) {
        // The mode can also be changed from the dock menu or a terminal.
        if config_changed_at() != self.saved_at.get() {
            self.load_saved();
        }
        let icon: adw::SwitchRow = self.get("tray");
        icon.set_active(tray::is_enabled());
        self.refresh_power();
        self.refresh_cpu();
        self.refresh_active(&self.sys.active());
    }

    fn refresh_power(&self) {
        let on_ac = self.sys.on_ac();
        self.show("battery_in_use", !on_ac);
        self.show("ac_in_use", on_ac);

        let battery = self.sys.battery();
        self.show("charge_bar", battery.is_some());
        let Some(battery) = battery else {
            self.set_text("charge", "AC");
            self.set_text("power_status", "Plugged in");
            self.set_text("time_left", "No battery");
            self.show("watts_box", false);
            return;
        };

        let discharging = battery.is_discharging();
        if self.was_discharging.replace(discharging) != discharging {
            self.smooth_watts.set(None);
            self.power_history.borrow_mut().clear();
        }
        let watts = battery.watts.filter(|watts| *watts > 0.1);
        let smooth = watts.map(|now| match self.smooth_watts.get() {
            Some(before) => before * 0.8 + now * 0.2,
            None => now,
        });
        self.smooth_watts.set(smooth);

        self.set_text("charge", &format!("{} %", battery.percent));
        let bar: gtk::LevelBar = self.get("charge_bar");
        bar.set_value(f64::from(battery.percent.min(100)));
        self.set_text("power_status", power_status(&battery, on_ac));
        let left = smooth.and_then(|watts| battery.hours_left(watts));
        self.set_text("time_left", &time_left(&battery, left));

        self.show("watts_box", watts.is_some());
        if let Some(watts) = watts {
            self.set_text("watts", &format!("{watts:.1} W"));
        }
        let caption = if battery.is_charging() { "Charging at" } else { "Power draw" };
        self.set_text("watts_caption", caption);

        // While plugged in, the battery can't tell how much the laptop uses.
        if let (true, Some(watts)) = (discharging, watts) {
            push(&self.power_history, watts);
        }
        self.show("power_graph", self.power_history.borrow().len() > 1);
        let graph: gtk::DrawingArea = self.get("power_graph");
        graph.queue_draw();

        let mode = self.saved.borrow().as_ref().map(|state| state.mode(Source::Battery));
        self.recorder.borrow_mut().record(&battery, mode);
        self.refresh_estimates(&battery);

        let health = match (battery.health(), battery.energy_full, battery.energy_design) {
            (Some(health), Some(full), Some(design)) => {
                format!("{health:.0} %  ({full:.1} of {design:.1} Wh)")
            }
            _ => "Unknown".to_string(),
        };
        self.set_text("health", &health);
        self.show("cycles_row", battery.cycles.is_some());
        if let Some(cycles) = battery.cycles {
            self.set_text("cycles", &cycles.to_string());
        }
    }

    /// Shows how long the battery would last in each mode, for the modes that have
    /// been used long enough to tell.
    fn refresh_estimates(&self, battery: &Battery) {
        let usage = Usage::load();
        let estimates = Mode::ALL.map(|mode| usage.hours(mode, battery));
        let any = estimates.iter().any(Option::is_some);
        for (mode, hours) in Mode::ALL.into_iter().zip(estimates) {
            let id = format!("battery_{}_left", mode.key());
            // Without an estimate the line stays empty, so all buttons line up.
            self.show(&id, any);
            self.set_text(&id, &hours.map(about).unwrap_or_default());

            let note = match hours {
                Some(hours) => format!("Estimated battery: {}.", about(hours).to_lowercase()),
                None => "No battery estimate yet. Use this mode on battery for 5 minutes with \
                         this window or the top bar icon open."
                    .to_string(),
            };
            let tooltip = format!("{}\n{note}", mode.summary(&self.hw));
            let button = self.mode_button(Source::Battery, mode);
            if button.tooltip_text().as_deref() != Some(tooltip.as_str()) {
                button.set_tooltip_text(Some(&tooltip));
            }
        }
    }

    fn refresh_cpu(&self) {
        let (all, each) = self.sys.cpu_times();
        let before = self.last_times.replace(Some((all, each.clone())));

        if let Some((all_before, _)) = &before {
            let usage = all.usage_since(all_before);
            self.set_text("cpu_usage", &format!("{:.0} %", usage * 100.0));
            push(&self.cpu_history, usage);
            let graph: gtk::DrawingArea = self.get("cpu_graph");
            graph.queue_draw();
        }

        let mut fastest = 0;
        let mut cores = self.cores.borrow_mut();
        for (cpu, time) in &each {
            let core = cores.entry(*cpu).or_insert_with(|| self.add_core(*cpu));
            let time_before = before
                .as_ref()
                .and_then(|(_, times)| times.iter().find(|(other, _)| other == cpu));
            if let Some((_, time_before)) = time_before {
                core.bar.set_value(time.usage_since(time_before));
            }
            let mhz = self.sys.cpu_mhz(*cpu);
            fastest = fastest.max(mhz.unwrap_or(0));
            let speed = mhz.map_or("–".to_string(), |mhz| format!("{mhz} MHz"));
            core.speed.set_label(&speed);
        }
        // Hide CPUs that were switched off.
        for (cpu, core) in cores.iter() {
            core.row.set_visible(each.iter().any(|(on, _)| on == cpu));
        }

        self.show("cpu_speed_tile", fastest > 0);
        self.set_text("cpu_speed", &format!("{:.1} GHz", f64::from(fastest) / 1000.0));
        let temp = self.sys.cpu_temp();
        self.show("cpu_temp_tile", temp.is_some());
        self.set_text("cpu_temp", &format!("{:.0} °C", temp.unwrap_or(0.0)));
        let degrees = temp.map_or("–".to_string(), |temp| format!("{temp:.0} °C"));
        self.set_text("fan_temp", &degrees);
        let fan = self.sys.fan_rpm();
        let rpm = fan.map_or("–".to_string(), |rpm| rpm.to_string());
        self.set_text("fan_speed", &rpm);
        self.show("fan_tile", fan.is_some());
        let fan = match fan {
            Some(0) => "Off".to_string(),
            Some(rpm) => format!("{rpm} rpm"),
            None => String::new(),
        };
        self.set_text("fan", &fan);
    }

    fn add_core(&self, cpu: usize) -> Core {
        let bar = gtk::LevelBar::builder()
            .valign(gtk::Align::Center)
            .css_classes(["core-bar"])
            .build();
        let speed = gtk::Label::builder()
            .width_chars(9)
            .xalign(1.0)
            .css_classes(["numeric", "dim-label"])
            .build();
        let row = adw::ActionRow::builder().title(format!("CPU {cpu}")).build();
        row.add_suffix(&bar);
        row.add_suffix(&speed);
        let group: adw::PreferencesGroup = self.get("cores_group");
        group.add(&row);
        Core { row, bar, speed }
    }

    fn refresh_active(&self, active: &Active) {
        let turbo = active.turbo.map(|on| if on { "Allowed" } else { "Off" }.to_string());
        let limit = active.cpu_limit.map(|percent| format!("{percent} %"));
        for (id, value) in [
            ("live_profile", &active.platform_profile),
            ("live_preference", &active.preference),
            ("live_limit", &limit),
            ("live_turbo", &turbo),
            ("live_governor", &active.governor),
        ] {
            self.show(&format!("{id}_row"), value.is_some());
            if let Some(value) = value {
                self.set_text(id, value);
            }
        }
    }
}

/// A widget from window.ui. A missing one is a bug, which the smoke test catches.
fn object<T: IsA<glib::Object>>(builder: &gtk::Builder, id: &str) -> T {
    builder
        .object(id)
        .unwrap_or_else(|| panic!("window.ui has no '{id}' of the expected type"))
}

/// Helper arguments that save every choice in `state`.
fn apply_args(state: &State) -> Vec<String> {
    let mut args = vec!["apply".to_string()];
    args.extend(state.assignments());
    args
}

/// An empty file that exists once the message about closing has been seen.
fn close_note_file() -> Option<PathBuf> {
    Some(state_dir()?.join("close-note-seen"))
}

fn close_note_seen() -> bool {
    close_note_file().is_some_and(|path| path.exists())
}

fn remember_close_note() {
    let Some(path) = close_note_file() else {
        return;
    };
    let dir = path.parent().map_or(Ok(()), fs::create_dir_all);
    if let Err(error) = dir.and_then(|()| fs::write(&path, "")) {
        eprintln!("Could not save the choice: {error}");
    }
}

fn config_changed_at() -> FileTimes {
    [tlp::CONF_PATH, fan::CONF_PATH]
        .map(|path| std::fs::metadata(path).ok()?.modified().ok())
}

fn push(history: &History, value: f64) {
    let mut history = history.borrow_mut();
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(value);
}

/// Draws `history` as a filled line. `top` is the value at the upper edge, or `None`
/// to fit the highest value.
fn set_up_graph(area: &gtk::DrawingArea, history: &History, top: Option<f64>) {
    let history = Rc::clone(history);
    area.set_draw_func(move |area, cr, width, height| {
        let history = history.borrow();
        if history.len() < 2 {
            return;
        }
        let (width, height) = (f64::from(width), f64::from(height));
        let highest = history.iter().copied().fold(0.0, f64::max);
        let top = top.unwrap_or(highest * 1.15).max(0.01);
        let step = width / (HISTORY - 1) as f64;
        // The newest reading is always at the right edge.
        let left = width - step * (history.len() - 1) as f64;
        let line = |cr: &cairo::Context| {
            for (index, value) in history.iter().enumerate() {
                let x = left + step * index as f64;
                let y = (height - 1.0) - (height - 2.0) * (value / top).min(1.0);
                cr.line_to(x, y);
            }
        };

        let color = area.color();
        let (red, green, blue) = (
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
        );
        let fade = cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
        fade.add_color_stop_rgba(0.0, red, green, blue, 0.35);
        fade.add_color_stop_rgba(1.0, red, green, blue, 0.0);

        cr.move_to(left, height);
        line(cr);
        cr.line_to(width, height);
        cr.close_path();
        // Drawing only fails when memory runs out; a missing frame is fine then.
        let _ = cr.set_source(&fade);
        let _ = cr.fill();

        line(cr);
        cr.set_source_rgba(red, green, blue, 1.0);
        cr.set_line_width(2.0);
        cr.set_line_join(cairo::LineJoin::Round);
        let _ = cr.stroke();
    });
}
