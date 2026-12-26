<p align="center">
  <img src="assets/com.cpupowermanager.App.svg" width="96" alt="" />
</p>

<h1 align="center">CPU Power Manager</h1>

<p align="center">Power modes, battery care and fan control for Ubuntu laptops, on top of <a href="https://linrunner.de/tlp/">TLP</a>.</p>

<p align="center">
  <a href="https://github.com/jegly/cpu-power-manager/actions/workflows/build.yml"><img src="https://github.com/jegly/cpu-power-manager/actions/workflows/build.yml/badge.svg" alt="Build" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT license" /></a>
</p>

<p align="center">
  <img src="screenshots/power.png" width="640" alt="Power page with a mode for battery and one for mains power" />
</p>

Pick one mode for battery and one for when you are plugged in. TLP applies them and switches between
them by itself, also at startup and with the window closed.

## Modes

| Mode | CPU on Intel | CPU on AMD and others | Devices |
|---|---|---|---|
| **Performance** | Full speed | Boost on | Always awake |
| **Balanced** | Full speed when needed | Boost on | TLP's standard: sleep on battery |
| **Power Saver** | Capped at 60 % | Boost off | Sleep when idle |
| **Longest Battery** | Capped at 40 % | Boost off | Deepest sleep |

Hover over a mode to see what it does. After you have used a battery mode for five minutes, its button also
shows about how long the battery would last in it, based on what your laptop drew in that mode.

Each mode also sets the energy preference, platform profile, Wi-Fi power saving and PCIe link power,
where the laptop has them.

On Intel the app limits the CPU by percentage and leaves turbo on. With turbo off, a laptop CPU drops
to its base clock, and some laptops set that as low as 800 MHz.

## Features

- **Battery:** percentage, time left, power draw with a graph, health and charge cycles
- **Charge limit:** stop at 60 to 95 % to slow battery wear, with a button to charge to full once
- **Fan control on ThinkPads:** automatic, a fixed speed, or by temperature
- **Top bar icon (optional):** battery state, modes and fan speed in a menu, without opening the window
- **Monitor:** CPU use, clock speeds, temperature, fan, and the settings the kernel is using
- **Tuning:** change single settings, such as turbo or Wi-Fi power saving, separately for battery and mains
- **Glass mode:** the desktop shows through the window. On by default, with adjustable opacity
- **Dock menu:** right-click the app's icon to switch the battery mode

<p align="center">
  <img src="screenshots/fan.png" width="420" alt="Fan page" />
  <img src="screenshots/battery.png" width="420" alt="Battery page" />
</p>
<p align="center">
  <img src="screenshots/monitor.png" width="420" alt="Monitor page" />
  <img src="screenshots/tuning.png" width="420" alt="Tuning page" />
</p>

<p align="center"><sub>Previews of the 2.0 layout with sample values.</sub></p>

## Install

Ubuntu 24.04 or newer. Download the `.deb` from [Releases](https://github.com/jegly/cpu-power-manager/releases), then:

```bash
sudo apt install ./cpu-power-manager_*.deb
```

**This removes `power-profiles-daemon`,** because TLP can't be installed next to it. The Power Mode
switch in Ubuntu's Quick Settings goes away, and this app takes its place.

To go back to how Ubuntu was:

```bash
sudo apt purge cpu-power-manager tlp
sudo apt install power-profiles-daemon
```

## Fan control

Works on ThinkPads only. The kernel driver keeps fan control off until you ask for it, so the first
time, press **Turn On** on the Fan page and restart.

- The fan can't be stopped, only slowed down.
- At 90 °C the laptop takes the fan back until the CPU is below 80 °C, unless it already runs at top speed.
- If the fan service stops or crashes, the fan goes back to automatic. The driver's own watchdog does the
  same if the service hangs.

A fan that runs too slowly makes the laptop hotter and the CPU slower. Use fixed speeds with care.

## Command line

```bash
cpu-power-manager status
cpu-power-manager set battery saver      # performance, balanced, saver, max
cpu-power-manager set ac performance
cpu-power-manager fan curve 50 80        # or: fan auto, fan fixed 4
```

## How it works

The window and the icon run as your user. Changes go through a small helper that runs as root and only
accepts a fixed list of settings. Switching modes and fan speed needs no password while you are logged in
at the computer; tuning, the charge limit and resetting do.

| File | What it holds |
|---|---|
| `/etc/tlp.d/90-cpu-power-manager.conf` | Your modes, tuning and charge limit, as TLP settings |
| `/etc/cpu-power-manager/fan.conf` | The fan speed or curve, if you set one |
| `/etc/modprobe.d/cpu-power-manager-fan.conf` | The driver option for fan control, once turned on |
| `~/.config/cpu-power-manager/appearance` | Glass mode |
| `~/.local/state/cpu-power-manager/usage` | Average power draw of each battery mode, for the estimates |

`/etc/tlp.conf` has the last word: a setting there wins over the app, and the app tells you when that
happens. **Reset to TLP Defaults** in the menu removes the app's settings.

## Build

GitHub Actions builds, tests and packages every push. The package is under **Artifacts** on the run's page.
To publish a release, run the **Release** workflow from the Actions tab. It bumps the version by itself.

To build it yourself, you need Rust 1.92 or newer:

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev
./build.sh
```

## Coming from version 1

- No more `sudo -E`: start it like any other app.
- Custom profiles, switching single CPU cores off and the high temperature notification are gone.
- `set-governor`, `set-frequency`, `set-turbo` and `apply-profile` are replaced by `set`.
- `~/.config/cpu-power-manager/config.toml` is no longer used and can be deleted.

## License

[MIT](LICENSE)
