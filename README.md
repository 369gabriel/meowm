<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/meowm-cream.png">
  <img src="docs/assets/meowm-ink.png" width="132" alt="meowm">
</picture>

# meowm

**A fast, minimal, dynamic-tiling Wayland compositor, written in Rust.**

Everything a desktop needs is built in: a bar, panels, notifications, an app
launcher, a settings app, screenshots and media keys. Nothing else comes
along.

[![Rust](https://img.shields.io/badge/Rust-2024-1e1e2e?style=flat-square&logo=rust&logoColor=cdd6f4&labelColor=181825)](https://www.rust-lang.org)
[![Wayland](https://img.shields.io/badge/Wayland-compositor-1e1e2e?style=flat-square&logo=wayland&logoColor=cdd6f4&labelColor=181825)](https://wayland.freedesktop.org)
[![Smithay](https://img.shields.io/badge/built%20on-Smithay%200.7-1e1e2e?style=flat-square&labelColor=181825)](https://github.com/Smithay/smithay)
[![NixOS](https://img.shields.io/badge/NixOS-flake-1e1e2e?style=flat-square&logo=nixos&logoColor=cdd6f4&labelColor=181825)](#install)
[![License](https://img.shields.io/badge/license-GPL--3.0-1e1e2e?style=flat-square&labelColor=181825)](#license)

[Rices](#rices) · [Features](#features) · [Install](#install) · [Configuration](#configuration) · [Keys](#default-keys) · [Development](#development)

<br>

<img src="docs/screenshots/cosmic.jpg" alt="meowm with the cosmic rice: Neovim, fastfetch and a bonsai over the Cosmic Cliffs" width="100%">

</div>

<br>

## Why meowm

- **Tiling that stays out of the way.** Master-stack, monocle, grid,
  centered-master and a scrolling strip, per workspace. Any window can float.
- **Built in, not bolted on.** The bar, Wi-Fi, Bluetooth, audio, battery,
  power menu, tray, notifications, launcher and settings are part of meowm.
  They talk to the daemons you already run (NetworkManager, BlueZ, PipeWire,
  UPower, logind), so there is no waybar, wofi, mako or swaybg to set up.
- **Fast.** Frames are drawn only when something changed, each monitor keeps
  its own clock (a 180 Hz panel never waits for a 60 Hz one), and blur costs
  almost nothing because it blurs the wallpaper once.
- **Smooth.** Windows, workspaces and the focus ring move on springs that keep
  their speed when interrupted. Touchpad swipes follow your fingers.
- **One file.** A commented TOML config that reloads when you save it, and a
  settings app that writes into it without touching your comments.

## Rices

Each rice is a wallpaper, a theme for meowm and its bar, and matching
terminal colors, in [`docs/rices`](docs/rices). The wallpapers are free to
share, credited [there](docs/rices/README.md#wallpapers-and-credits).

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/kanagawa.jpg" alt="kanagawa rice">
      <p align="center"><b>kanagawa</b><br><sub>Hokusai's Great Wave · centered-master · bar at the bottom</sub></p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/komona.jpg" alt="komona rice">
      <p align="center"><b>komona</b><br><sub>Pepper&amp;Carrot · Gruvbox · grid, with the battery panel open</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/healer.jpg" alt="healer rice">
      <p align="center"><b>healer</b><br><sub>Pepper&amp;Carrot · Nord · picking a wallpaper in Settings</sub></p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/rendezvous.jpg" alt="rendezvous rice">
      <p align="center"><b>rendezvous</b><br><sub>Pepper&amp;Carrot · Rosé Pine Dawn · the scrolling layout</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2">
      <img src="docs/screenshots/cosmic-overview.jpg" alt="the overview">
      <p align="center"><b>The overview</b><br><sub>Mod+O or a 4-finger swipe up: every workspace at a glance, stacked vertically</sub></p>
    </td>
  </tr>
</table>

## Features

<details open>
<summary><b>Windows and layouts</b></summary>

- xdg-shell windows, popups and dialogs, with server-side borders
- layouts per workspace: master-stack, monocle, grid, centered-master and
  scrolling; or one for all workspaces on every monitor
  (`layout.global = true`)
- scrolling: each window is a column on a strip that can be wider than the
  monitor, and the view slides to show the focused one. New windows open
  next to the focused column; `column_width` (or `master_ratio`, or a
  Mod+right drag) sets a column's width, and `center_focused` keeps the
  focused one in the middle (`[layout.scrolling]`)
- floating toggle, plus Mod+drag: tiled windows trade places (left) or move
  the master split (right), floating ones move or resize; set
  `drag_tiled = "float"` to float tiles when dragged instead. A window
  dragged to another monitor is drawn on both while it crosses over
- fullscreen
- workspaces stacked vertically (or side by side: `[layout]
  workspace_direction`), for switching and in the overview
- dynamic workspaces: only the ones in use, plus one empty one after them,
  can be reached and show in the bar; one emptied between used ones closes
  and the ones after it move up (`[layout] dynamic_workspaces`, on by
  default; `workspaces` is then the most there can be)
- focus follows the mouse, across monitors too; when a binding focuses
  another monitor the pointer jumps there (`general.focus_follows_mouse`,
  `general.warp_pointer`)
- keybindings, window rules and autostart

</details>

<details>
<summary><b>Looks and feel</b></summary>

- animations for windows opening, closing, moving and resizing, workspace
  switches and the focus ring. Each is a spring or an easing curve
  (`[animations]`); springs keep their speed when the target changes
  midway, and `slowdown` scales them all
- rounded corners (`decoration.corner_radius`), borders that follow them,
  and soft shadows (`[decoration.shadow]`)
- blur behind translucent windows and bars (`[decoration.blur]`, per
  window with `[[rule]] blur`, per bar or panel with `[[layer_rule]]`). It
  blurs the wallpaper, not the windows behind, so it costs almost nothing:
  the blurred copy is made once, when the wallpaper loads
- an overview (Mod+O, or a 4-finger swipe up): each monitor zooms out to
  show its workspaces. Click a window to go to it or a workspace to switch
  to it, scroll to move between workspaces, Escape or Enter to go back
  (`[overview]`)
- dragging a window lifts it: it shrinks a little and turns slightly
  see-through, and settles back when dropped (`animations.window_drag`)
- the cursor can hide itself after a while without moving
  (`[cursor] hide_after`)

</details>

<details>
<summary><b>Touchpad, mouse and gestures</b></summary>

- every libinput setting, per device type and per device, re-applied when
  the config is saved. Touchpads tap to click and scroll naturally unless
  set otherwise (`[input.touchpad]`)
- a 3-finger swipe moves between workspaces, following the fingers; a quick
  flick switches, a slow partial drag snaps back, and the ends stretch like
  a rubber band (`[gestures.workspace_swipe]`)
- bindings for touchpad swipes, pinches and holds, the mouse wheel and
  mouse buttons, in `[binds]` like keys (`Mod+WheelScrollDown`,
  `Mod+MouseMiddle`, `swipe:4:up`, `pinch:3:in`, `hold:4`). Gestures nothing
  is bound to still reach apps, so pinch-zoom in browsers keeps working

</details>

<details>
<summary><b>Monitors</b></summary>

- monitors through DRM/KMS: mode, position, scale (guessed from pixel
  density when unset), rotation, variable refresh rate, per-monitor
  wallpaper, background and layout
- profiles chosen by which monitors are connected, and auto-arrange for
  monitors without a position
- hotplug: windows on an unplugged monitor move over, and go back when it
  returns, even on another port; pinned workspaces follow their monitor
- closing the laptop lid turns its panel off when another monitor is on
- mirroring: `mirror = "eDP-1"` in a monitor's `[[output]]` shows that
  monitor's picture, scaled to fit; or at run time,
  `meowm msg output HDMI-A-1 mirror eDP-1` (`mirror off` stops)
- modes a monitor doesn't list: `custom_mode = true` with
  `mode = "2560x1440@75"` (standard CVT timings), or exact timings with
  `modeline`
- changes at run time with `meowm msg output`, wlr-randr, wdisplays or
  kanshi; `meowm msg output dump` prints the current layout as config
- VT switching with Ctrl+Alt+F1…F12

</details>

<details>
<summary><b>The shell: bar, panels, notifications, launcher</b></summary>

`meowm-shell` draws the bar and everything that opens from it, with its own
small toolkit (`meowm-ui`), on the CPU, at each monitor's exact fractional
scale. It is configured in `[shell]` of the same file.

- **bar** on every monitor (or the ones listed): workspaces (click to switch,
  scroll to step), the layout (click or scroll to change it), the focused
  window's title, a clock, the tray and the status icons. Modules go left,
  center or right (`[shell.bar]`); colors in `[shell.theme]`, font and size
  in `[shell]`
- **panels**, opened from their icons; clicking anywhere else or Escape
  closes them:
  - battery: level, time left, the power mode (power-profiles-daemon's
    profiles, or auto-cpufreq's: see [Power modes](#power-modes)), and a
    conservation mode switch on laptops whose battery can stop charging
    early (UPower 1.90 or later) (`[shell.battery]`)
  - power: lock, log out, suspend, hibernate, reboot, power off, asking
    first for the ones that end the session (`[shell.power]`)
  - audio: output and input volume and mute, the default devices, and the
    volume of each app; scroll on the icon to change the volume, right
    click to mute (`[shell.audio]`)
  - network: Wi-Fi on and off, networks to join (asking for the password in
    the panel), wired status; NetworkManager's password requests show up
    here too (`[shell.network]`)
  - Bluetooth: on and off, devices to connect and pair (codes are confirmed
    in the panel), with their battery level; right click a device to
    connect or disconnect, trust or forget it (`[shell.bluetooth]`)
- **tray** for apps' icons (StatusNotifierItem: Discord, Steam, Telegram,
  nm-applet): click one, right click for its menu, scroll on it
  (`[shell.tray]`)
- **notifications**: the shell is the notification daemon. Popups show in a
  corner of the focused monitor, longer while the pointer is on them, with
  their actions as buttons. The bell counts the unread ones and opens the
  notification center; right click it for do-not-disturb
  (`[shell.notifications]`). Errors in the config file show up here too,
  until fixed. Turn it off to keep using mako or dunst
- **launcher** (Mod+R): type to search the installed apps (by name,
  description, keywords or command; fuzzy). Apps you start often and
  lately come first (`[shell.launcher]`)
- **settings** (Mod+S, `meowm-settings`, or "Settings" in the launcher):
  - sound: devices, each app's volume and which output it plays on
  - power: power mode, battery conservation, when to dim, lock, turn the
    screen off and suspend
  - network and Bluetooth
  - wallpaper: thumbnails of the pictures in your wallpaper folders, and how
    the picture fits the screen
  - keyboard, touchpad and mouse: repeat delay and rate, tap to click,
    natural scrolling, speeds
  - workspaces and windows: dynamic workspaces, direction, layout, gaps,
    focus follows mouse

  Preferences are written into your meowm.toml, keeping its comments, and
  apply at once.
- readable by screen readers (Orca, through AT-SPI): every bar, panel,
  popup and the launcher list their buttons, switches, sliders and text
- a separate process, so a crash in it never takes windows down: meowm
  starts it, restarts it if it exits (waiting longer each time) and stops it
  with `enable = false`. waybar and other layer-shell bars still work

</details>

<details>
<summary><b>Built in, no helper programs needed</b></summary>

- volume, mute, mic mute, media and brightness keys, with a small popup
  showing the level (`[osd]`). Volume goes through PulseAudio/PipeWire,
  media keys to the most relevant MPRIS player, brightness through logind
  (no root, no brightnessctl)
- wallpaper (`[wallpaper]`, or per monitor in `[[output]]`): fill, fit,
  stretch, center or tile
- screenshots of an area, a window, a monitor or all monitors, saved as PNG
  to `~/Pictures/Screenshots` and/or copied to the clipboard
  (`[screenshot]`). Picking an area freezes every monitor: drag a rectangle
  (across monitors too), click a window or a monitor, or press A for all of
  them; then choose Copy, Save or Copy & save (or C, S, Enter)
- idle (`[idle]`, off by default): dim, then lock, then turn the monitors
  off, then suspend; apps playing video hold it off. Optionally lock before
  the computer sleeps
- X11 apps through xwayland-satellite, started only when the first X11 app
  opens (`[xwayland]`)

</details>

<details>
<summary><b>Desktop tools and protocols</b></summary>

- panels, docks and wallpapers (layer shell: waybar, swaybg)
- screen lockers (swaylock). If the locker crashes the session stays
  locked; start a new one to get back in. swaylock checks your password
  through PAM, so it needs a `/etc/pam.d/swaylock`; without one every
  password is refused. On NixOS: `security.pam.services.swaylock = {};`
- screenshots and screen recording (grim, wf-recorder), and screen sharing
  in OBS, browsers and calls through the portal (see
  [Screen sharing](#screen-sharing))
- clipboard managers, task bars that list, focus and close windows,
  wlr-randr / wdisplays / kanshi for monitor changes
- games: pointer lock and relative motion; touchpad gestures reach apps
- idle notification and inhibition, shortcut capture for VMs, sandboxed
  (Flatpak) apps kept away from the privileged protocols above
- input methods (fcitx5, ibus) for apps that support text-input-v3, with
  the candidate list under the text cursor; virtual keyboards (wtype)
- IPC: `meowm msg` talks to the running meowm, e.g. `meowm msg windows`,
  `meowm msg action workspace 3`, `meowm msg output eDP-1 scale 1.25` and
  `meowm msg subscribe` (JSON events for scripts and bars). Add `--json` for
  raw replies

</details>

### Status

Everything above is built. Milestones 1 to 7 (nested, real hardware,
desktop protocols, animations, built-ins, the bar and its panels) are done;
8 and 9 (notifications, the launcher, blur, mirroring, custom modes, input
methods, screen readers) are built and need more testing on a TTY. Tearing
for games is not done: the Smithay version meowm uses can't flip pages
without waiting for the vertical blank.

## Install

### NixOS

The flake has a package and a NixOS module. The module installs meowm as a
session (so ly, GDM or SDDM list it) and sets up screen sharing:

```nix
# flake inputs: meowm.url = "github:369gabriel/meowm";
imports = [ inputs.meowm.nixosModules.default ];
programs.meowm.enable = true;
```

### From source

Elsewhere, build it with Cargo. It needs libinput, libxkbcommon, Mesa
(libgbm), libdrm, udev, libseat, Wayland, libpulse and fontconfig:

```sh
cargo build --release
# then install target/release/{meowm,meowm-shell,meowm-settings}
# and resources/meowm.desktop into /usr/share/wayland-sessions
```

### Starting it

Pick **meowm** in your display manager, or log in on a free TTY and run
`meowm`. On the first start it writes the default config, with every setting
explained, to `~/.config/meowm/meowm.toml`. Super+Shift+E quits.

## Configuration

meowm reads `~/.config/meowm/meowm.toml`, or the file given with `--config`.
A missing file means the defaults, and every setting is optional. Changes
apply as soon as you save. If the new file has an error, meowm keeps the old
config, logs the line and column, and shows it as a notification.

```sh
meowm default-config > ~/.config/meowm/meowm.toml   # fully commented defaults
meowm validate                                      # check a config without starting
```

A few things to start with:

```toml
[general]
terminal = "foot"

[wallpaper]
path = "~/Pictures/Wallpapers/great-wave.jpg"

[layout]
default = "scrolling"

[decoration]
corner_radius = 12

[decoration.blur]
enable = true

[input.keyboard]
layout = "br"
repeat_delay = 300
```

Or start from one of the [rices](docs/rices).

### Power modes

The battery panel and the settings' Power page switch power modes through
power-profiles-daemon (Power saver, Balanced, Performance) when it runs.
Without it, if auto-cpufreq is installed, they offer its modes instead:
Power saver, Automatic and Performance, which run
`pkexec auto-cpufreq --force=powersave|reset|performance`.

meowm has no password dialog for pkexec, so allow that one command without
one. On NixOS:

```nix
security.polkit.extraConfig = ''
  polkit.addRule(function (action, subject) {
    if (action.id == "org.freedesktop.policykit.exec"
        && action.lookup("program") == "/run/current-system/sw/bin/auto-cpufreq"
        && subject.isInGroup("wheel")) {
      return polkit.Result.YES;
    }
  });
'';
```

(The program is the path `which auto-cpufreq` prints.) Until then, choosing a
mode shows a note in the panel. `services.power-profiles-daemon.enable` is
the other way, but it can't run alongside auto-cpufreq.

### Screen sharing

Apps share the screen (OBS's "Screen Capture (PipeWire)", browsers, calls)
through xdg-desktop-portal with its wlr backend, which copies frames from
meowm. When an app asks, meowm dims every monitor but the one under the
pointer: click the one to share, or press Escape to cancel. Windows can't be
shared on their own yet, only whole monitors.

It needs, besides `meowm --session`:
- xdg-desktop-portal-wlr installed, and chosen for screen sharing under
  meowm: `resources/meowm-portals.conf`, installed by the package as
  `share/xdg-desktop-portal/meowm-portals.conf`
- the portal told to ask meowm: `resources/xdg-desktop-portal-wlr.ini`.
  Without it the portal uses slurp (click a monitor, no labels) or fails

On NixOS the flake's module does all of it. Elsewhere, install
xdg-desktop-portal-wlr, put `meowm-portals.conf` in
`~/.config/xdg-desktop-portal/`, and copy the `.ini` to
`~/.config/xdg-desktop-portal-wlr/meowm`.

## Default keys

`Mod` is Super on a TTY and Alt when nested, so it doesn't clash with the
host's bindings. Both are configurable (`general.mod_key`,
`general.mod_key_nested`), and so is every binding below (`[binds]`).

| Keys | Action |
|---|---|
| Mod+Return | terminal (`general.terminal`, default kitty) |
| Mod+R | app launcher |
| Mod+S | settings |
| Mod+Q | close window |
| Mod+H/J/K/L or arrows | focus |
| Mod+Ctrl+H/J/K/L | move window |
| Mod+Shift+Return | swap with master |
| Mod+1…9 | go to workspace |
| Mod+Shift+1…9 | move window to workspace |
| Mod+Tab | previous workspace |
| Mod+O, 4-finger swipe up | overview |
| Mod+wheel / Mod+Ctrl+wheel | next or previous workspace / move window there |
| 3-finger swipe | next or previous workspace |
| Mod+V | toggle floating |
| Mod+F | toggle fullscreen |
| Mod+Space / Mod+Shift+Space | next / previous layout |
| Mod+Minus / Mod+Equal | shrink / grow master |
| Mod+Comma / Mod+Period | more / fewer masters |
| Mod+left drag / Mod+right drag | tiled: swap places / move the master split; floating: move / resize |
| Print / Alt+Print / Ctrl+Print / Shift+Print | screenshot a region / window / monitor / all monitors |
| Mod+Alt+L | lock (`idle.locker`) |
| Mod+N / Mod+Shift+N | notification center / close the popups |
| Mod+Ctrl+N | do-not-disturb on or off |
| Mod+Ctrl+R | power menu |
| volume, media and brightness keys | what they say, also when locked |
| Mod+Shift+R | reload config |
| Mod+Shift+E | quit |

## Development

Everything builds inside the flake's dev shell:

```sh
nix develop
cargo run -p meowm            # opens meowm as a window in the current session
cargo test --workspace
```

meowm logs the socket it listens on (`WAYLAND_DISPLAY=wayland-N`). To start an
app inside it, use a keybinding or run `WAYLAND_DISPLAY=wayland-2 kitty`.
Logging is controlled with `RUST_LOG`; the default is
`meowm=info,smithay=warn`.

**On a TTY.** Switch to a free VT (Ctrl+Alt+F3), log in, and run `meowm` from
the dev shell or the built package. It needs logind (or seatd) for access to
the GPU and input devices. Logs also go to
`~/.local/state/meowm/meowm.log` (the previous run's to `meowm.log.old`),
and the shell's to `meowm-shell.log`. Ctrl+Alt+F1…F12 always switch VTs.
`meowm outputs` lists connected monitors with the names `[[output]]` accepts
and their modes; it only reads, so it's safe to run anywhere.

`--session` is for starting meowm from a display manager: it shares
`WAYLAND_DISPLAY` with systemd and D-Bus so portals can find it. Leave it
off while testing next to another desktop, or that desktop's services
would follow meowm instead.

### Project layout

| Path | What's there |
|---|---|
| `crates/meowm` | the compositor: `layout/` (pure tiling logic, unit tested without Wayland), `handlers/` (Wayland protocols), `input/` (keys, pointer, grabs, gestures), `backend/` (winit nested, udev on a TTY), `render.rs` and `shaders.rs`, the animation engine, and the built-ins (`services.rs`, `osd.rs`, `idle.rs`, `wallpaper.rs`, `screenshot.rs`, `xwayland.rs`) |
| `crates/meowm-config` | the config schema, defaults and validation |
| `crates/meowm-ipc` | actions shared by keybindings and IPC, and the IPC protocol |
| `crates/meowm-ui` | the shell's toolkit: text (cosmic-text), shapes (tiny-skia), views laid out into scenes of draw ops and click regions |
| `crates/meowm-shell` | the bar, panels, notifications, launcher and settings window, and their D-Bus services |
| `resources/` | the commented default config (embedded in the binary), desktop entries, the icon, portal config |
| `docs/` | rices, screenshots and the icon |

## Credits

Built on [Smithay](https://github.com/Smithay/smithay). The screenshots use
art by David Revoy from [Pepper&Carrot](https://www.peppercarrot.com)
(CC BY 4.0), Katsushika Hokusai's *The Great Wave off Kanagawa* (public
domain) and the Cosmic Cliffs by NASA, ESA, CSA, and STScI (CC BY 4.0); see
[docs/rices](docs/rices/README.md#wallpapers-and-credits) for each one.

## License

GPL-3.0-or-later.
