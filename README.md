<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/meowm-cream.png">
  <img src="docs/assets/meowm-ink.png" width="96" alt="meowm">
</picture>

# meowm

meowm is a dynamic-tiling Wayland compositor. It has its own bar, panels,
notifications, app launcher, settings app, screenshots and media keys, so you
don't need to set up waybar, wofi, mako or swaybg next to it.

<img src="docs/screenshots/cosmic.jpg" alt="meowm with the cosmic rice: Neovim, fastfetch and a bonsai over the Cosmic Cliffs" width="100%">

## Rices

Each rice is a wallpaper, a theme for meowm and its bar, and matching
terminal colors, in [`docs/rices`](docs/rices). The wallpapers are free to
share and credited [there](docs/rices/README.md#wallpapers-and-credits).

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/kanagawa.jpg" alt="kanagawa rice">
      <p align="center"><b>kanagawa</b><br><sub>Hokusai's Great Wave, centered-master, bar at the bottom</sub></p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/komona.jpg" alt="komona rice">
      <p align="center"><b>komona</b><br><sub>Pepper&amp;Carrot, Gruvbox, grid, battery panel open</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/healer.jpg" alt="healer rice">
      <p align="center"><b>healer</b><br><sub>Pepper&amp;Carrot, Nord, picking a wallpaper in Settings</sub></p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/rendezvous.jpg" alt="rendezvous rice">
      <p align="center"><b>rendezvous</b><br><sub>Pepper&amp;Carrot, Rosé Pine Dawn, scrolling layout</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2">
      <img src="docs/screenshots/cosmic-overview.jpg" alt="the overview">
      <p align="center"><b>overview</b><br><sub>Mod+O or a 4-finger swipe up</sub></p>
    </td>
  </tr>
</table>

## Features

### Windows and layouts

- Layouts per workspace: master-stack, monocle, grid, centered-master and
  scrolling. `layout.global = true` uses one layout everywhere.
- Scrolling: each window is a column on a strip that can be wider than the
  monitor, and the view slides to the focused one. New windows open next to
  the focused column. Set a column's width with `column_width`,
  `master_ratio` or a Mod+right drag, and keep the focused one centered with
  `center_focused` (`[layout.scrolling]`).
- Any window can float. Mod+left drag swaps tiled windows and moves floating
  ones; Mod+right drag moves the master split or resizes. With
  `drag_tiled = "float"`, dragging a tiled window floats it instead.
- Fullscreen.
- Workspaces are stacked vertically, or side by side with
  `[layout] workspace_direction`.
- Dynamic workspaces: the bar shows the ones in use plus one empty one after
  them. Emptying one in the middle closes it and the rest move up. On by
  default (`[layout] dynamic_workspaces`); `workspaces` is then the maximum.
- Focus follows the mouse, across monitors too. When focus moves to another
  window or monitor, the pointer jumps to its center
  (`general.focus_follows_mouse`, `general.warp_pointer`).
- Keybindings, window rules and autostart.

### Looks

- Animations for opening, closing, moving and resizing windows, switching
  workspaces and the focus ring, each a spring or an easing curve
  (`[animations]`). An animation interrupted midway keeps its speed.
  `slowdown` scales them all.
- Rounded corners (`decoration.corner_radius`) and shadows
  (`[decoration.shadow]`).
- Blur behind translucent windows and bars (`[decoration.blur]`). Turn it on
  per window with `[[rule]] blur`, for meowm's own bar, panels, launcher and
  notifications with `blur = true` in their sections, and for other bars and
  launchers with `[[layer_rule]]`. What shows through is the blurred
  wallpaper, not the windows behind.
- Overview (Mod+O, or a 4-finger swipe up): each monitor zooms out to show
  its workspaces. Click a window or a workspace to go there, scroll to move
  between workspaces, Escape or Enter to go back (`[overview]`).
- The cursor can hide after a while without moving (`[cursor] hide_after`).

### Touchpad, mouse and gestures

- Every libinput setting, per device type and per device. Touchpads tap to
  click and scroll naturally unless set otherwise (`[input.touchpad]`).
- A 3-finger swipe moves between workspaces and follows the fingers. A quick
  flick switches, a slow partial drag snaps back
  (`[gestures.workspace_swipe]`).
- Bind touchpad swipes, pinches and holds, the mouse wheel and mouse buttons
  in `[binds]` like keys: `Mod+WheelScrollDown`, `Mod+MouseMiddle`,
  `swipe:4:up`, `pinch:3:in`, `hold:4`. Gestures that aren't bound still
  reach apps, so pinch-zoom in browsers keeps working.

### Monitors

- Mode, position, scale (guessed from pixel density when unset), rotation,
  variable refresh rate, and a wallpaper, background and layout per monitor.
- Profiles chosen by which monitors are connected. Monitors without a
  position are arranged automatically.
- Hotplug: windows on an unplugged monitor move to another one and go back
  when it returns, even on a different port.
- Closing the laptop lid turns its panel off when another monitor is on.
- Mirroring: `mirror = "eDP-1"` in an `[[output]]`, or
  `meowm msg output HDMI-A-1 mirror eDP-1` at run time (`mirror off` stops).
- Modes a monitor doesn't list: `custom_mode = true` with
  `mode = "2560x1440@75"`, or exact timings with `modeline`.
- Change monitors at run time with `meowm msg output`, wlr-randr, wdisplays
  or kanshi. `meowm msg output dump` prints the current setup as config.

### Bar, panels, notifications and launcher

These are drawn by `meowm-shell` and configured in `[shell]` of the same
file.

- **Bar** on every monitor, or the ones listed: workspaces, layout, focused
  window title, clock, tray and status icons. Modules go left, center or
  right (`[shell.bar]`). Colors in `[shell.theme]`, font and size in
  `[shell]`.
- **Battery panel**: level, time left, power mode (see
  [Power modes](#power-modes)), and a conservation switch on laptops that
  can stop charging early, with UPower 1.90 or later (`[shell.battery]`).
- **Power panel**: lock, log out, suspend, hibernate, reboot, power off. It
  asks before ending the session (`[shell.power]`).
- **Audio panel**: output and input volume, default devices, and each app's
  volume. Scroll on the icon to change the volume, right click to mute
  (`[shell.audio]`).
- **Network panel**: Wi-Fi on and off, networks to join with the password
  asked in the panel, wired status (`[shell.network]`).
- **Bluetooth panel**: on and off, devices to pair and connect with their
  battery level. Right click a device to disconnect, trust or forget it
  (`[shell.bluetooth]`).
- **Tray** for app icons such as Discord, Steam or nm-applet. Right click
  for the app's menu (`[shell.tray]`).
- **Notifications**: popups in a corner of the focused monitor, with their
  actions as buttons. The bell opens the notification center; right click it
  for do-not-disturb (`[shell.notifications]`). Config errors show up here
  until fixed. Turn it off to keep using mako or dunst.
- **Launcher** (Mod+R): fuzzy search over installed apps by name,
  description, keywords or command. Apps you open often come first
  (`[shell.launcher]`).
- **Settings** (Mod+S, or `meowm-settings`): sound, power, network,
  Bluetooth, night light, wallpaper, default apps, keyboard, touchpad, mouse, workspaces
  and windows. Changes are written into `meowm.toml`, keeping its comments,
  and apply at once.

The bar and panels work with screen readers (Orca). If `meowm-shell`
crashes, your windows stay and meowm restarts it. Set `enable = false` to
use waybar or another layer-shell bar instead.

### Built in

- Volume, mute, mic mute, media and brightness keys, with a popup showing
  the level (`[osd]`). Brightness goes through logind, so no root or
  brightnessctl.
- Wallpaper (`[wallpaper]`, or per monitor in `[[output]]`): fill, fit,
  stretch, center or tile.
- Night light (`[night_light]`, off by default): a switch for warmer
  colors, on all the time or on a schedule (set hours, or sunset to
  sunrise at a `latitude` and `longitude`), fading in and out. It changes
  the monitors' gamma, so screenshots and screen sharing aren't tinted.
  `night-light toggle` (or `on`, `off`, `auto`) overrides it.
- Screenshots of an area, a window, a monitor or all monitors, saved to
  `~/Pictures/Screenshots` and/or copied (`[screenshot]`). Picking an area
  freezes the screen: drag a rectangle, click a window or monitor, or press
  A for all, then C to copy, S to save or Enter for both.
- Idle (`[idle]`, off by default): dim, lock, turn monitors off, suspend.
  Video playback holds it off. Optionally lock before sleep.
- Lock screen (the `lock` action, `idle.lock`, `idle.lock_before_sleep`).
  Passwords are checked through PAM with the `meowm` service, or `login`
  when `/etc/pam.d/meowm` doesn't exist. The NixOS module adds
  `security.pam.services.meowm`. External lockers such as swaylock aren't
  supported.
- X11 apps through xwayland-satellite, started when the first one opens
  (`[xwayland]`).

### Works with

- Layer-shell bars, docks and wallpapers (waybar, swaybg).
- grim and wf-recorder, and screen sharing in OBS, browsers and calls (see
  [Screen sharing](#screen-sharing)).
- Clipboard managers, task bars, wlr-randr, wdisplays, kanshi.
- Games: pointer lock and relative motion. Tearing isn't supported.
- Idle inhibitors, shortcut capture for VMs. Flatpak apps can't use the
  privileged protocols.
- Input methods (fcitx5, ibus) in apps with text-input-v3, and virtual
  keyboards (wtype).
- `meowm msg` for scripts: `meowm msg windows`,
  `meowm msg action workspace 3`, `meowm msg output eDP-1 scale 1.25`, and
  `meowm msg subscribe` for JSON events. Add `--json` for raw replies.

## Install

### NixOS

The flake has a package and a NixOS module. The module adds meowm as a
session for ly, GDM or SDDM and sets up screen sharing:

```nix
# flake inputs: meowm.url = "github:369gabriel/meowm";
imports = [ inputs.meowm.nixosModules.default ];
programs.meowm.enable = true;
```

### From source

Build it with Cargo. It needs libinput, libxkbcommon, Mesa (libgbm), libdrm,
udev, libseat, Wayland, libpulse and fontconfig.

```sh
cargo build --release
# then install target/release/{meowm,meowm-shell,meowm-settings}
# and resources/meowm.desktop into /usr/share/wayland-sessions
```

### Starting it

Pick meowm in your display manager, or run `meowm` on a free TTY. The first
start writes a commented default config to `~/.config/meowm/meowm.toml`.
Super+Shift+E quits.

## Configuration

meowm reads `~/.config/meowm/meowm.toml`, or the file given with `--config`.
Every setting is optional. Changes apply when you save. If the file has an
error, meowm keeps the previous config and shows the line and column in a
notification.

```sh
meowm default-config > ~/.config/meowm/meowm.toml   # commented defaults
meowm validate                                      # check a config without starting
```

For example:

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

The battery panel and the Power page in Settings switch modes through
power-profiles-daemon (Power saver, Balanced, Performance) when it runs.
Without it, if auto-cpufreq is installed, they offer Power saver, Automatic
and Performance, which run
`pkexec auto-cpufreq --force=powersave|reset|performance`.

meowm has no password dialog for pkexec, so allow that command without one.
On NixOS:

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

Use the path `which auto-cpufreq` prints. Until the rule is in place,
choosing a mode shows a note in the panel. `services.power-profiles-daemon`
is the other option, but it can't run alongside auto-cpufreq.

### Screen sharing

Apps share the screen through xdg-desktop-portal with its wlr backend. When
an app asks, meowm dims every monitor but the one under the pointer: click
the one to share, or press Escape to cancel. If the app also accepts a
window, press Tab to pick one instead. The window under the pointer is
outlined; click it to share it. A shared window keeps updating while its
workspace is hidden, and nothing that covers it shows up in the share.

On NixOS the module sets this up. Elsewhere:

1. Install xdg-desktop-portal-wlr, 0.8 or later for sharing windows.
2. Copy `resources/meowm-portals.conf` to `~/.config/xdg-desktop-portal/`.
3. Copy `resources/xdg-desktop-portal-wlr.ini` to
   `~/.config/xdg-desktop-portal-wlr/meowm`. Without it the portal falls back
   to slurp or fails.
4. Start meowm with `meowm --session`.

## Default keys

`Mod` is Super, or Alt when meowm runs in a window inside another desktop
(`general.mod_key`, `general.mod_key_nested`). Every binding can be changed
in `[binds]`.

| Keys | Action |
|---|---|
| Mod+Return | terminal (`general.terminal`, else `$TERMINAL` or the first one installed) |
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
| Mod+left drag / Mod+right drag | tiled: swap / move master split; floating: move / resize |
| Print / Alt+Print / Ctrl+Print / Shift+Print | screenshot area / window / monitor / all monitors |
| Mod+Alt+L | lock |
| Mod+N / Mod+Shift+N | notification center / close popups |
| Mod+Ctrl+N | do-not-disturb |
| Mod+Ctrl+R | power menu |
| volume, media and brightness keys | work when locked too |
| Mod+Shift+R | reload config |
| Mod+Shift+E | quit |

## Troubleshooting

- Logs are in `~/.local/state/meowm/`: `meowm.log`, `meowm.log.old` for the
  previous session, and `meowm-shell.log`. Set `RUST_LOG=meowm=debug` for
  more.
- `meowm outputs` lists connected monitors and their modes, for
  `[[output]]`. It only reads, so it's safe to run anywhere.
- Ctrl+Alt+F1…F12 switch VTs and Super+Shift+E quits, even if something is
  stuck.
- Display managers run `meowm --session`, which also registers the session
  with systemd and D-Bus so portals work. Plain `meowm` on a TTY runs fine,
  but screen sharing needs `--session`.

## Credits

Built on [Smithay](https://github.com/Smithay/smithay). The screenshots use
art by David Revoy from [Pepper&Carrot](https://www.peppercarrot.com)
(CC BY 4.0), Katsushika Hokusai's *The Great Wave off Kanagawa* (public
domain) and the Cosmic Cliffs by NASA, ESA, CSA, and STScI (CC BY 4.0). See
[docs/rices](docs/rices/README.md#wallpapers-and-credits) for each one.

## License

GPL-3.0-or-later.
