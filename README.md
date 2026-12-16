# meowm

A fast, minimal, dynamic-tiling Wayland compositor written in Rust on
[Smithay](https://github.com/Smithay/smithay). See [docs/plan.md](docs/plan.md)
for the full design and milestones.

## Status

Milestones 1 (nested), 2 (real hardware, on a TTY), 3 (desktop protocols
and IPC), 4 (animations, visuals and gestures) and 5 (built-ins) are done.
Milestone 6 (the shell: a bar of meowm's own) and 7 (the shell's panels:
battery, power menu, audio, network, Bluetooth and the tray) are done.
Milestone 8 (notifications and the app launcher) and 9 (polish: blur,
mirroring, custom modes, input methods, screen readers) are built and
need testing on a TTY. Tearing for games is not done: the Smithay version
meowm uses can't flip pages without waiting for the vertical blank.

Windows and layout:
- xdg-shell windows, popups and dialogs, with server-side borders
- layouts per workspace: master-stack, monocle, grid, centered-master and
  scrolling; or one for all workspaces on every monitor
  (`layout.global = true`)
- scrolling: each window is a column on a strip that can be wider than the
  monitor, and the view slides to show the focused one. New windows open
  next to the focused column; `column-width` (or `master-ratio`, or a
  Mod+right drag) sets a column's width (`[layout.scrolling]`)
- floating toggle, plus Mod+drag: tiled windows trade places (left) or move
  the master split (right), floating ones move or resize; set
  `drag_tiled = "float"` to float tiles when dragged instead
- fullscreen
- workspaces 1–9 per monitor
- focus follows the mouse, across monitors too; when a binding focuses
  another monitor the pointer jumps there (`general.focus_follows_mouse`,
  `general.warp_pointer`)
- keybindings and window rules
- a TOML config that reloads when you save it. On the first start meowm
  writes the default one, with every setting explained, to
  `~/.config/meowm/meowm.toml`
- autostart

On a TTY:
- monitors through DRM/KMS: mode, position, scale (guessed from pixel
  density when unset), rotation, variable refresh rate, per-monitor
  background and layout
- profiles chosen by which monitors are connected, and auto-arrange for
  monitors without a position
- monitor hotplug: windows on an unplugged monitor move over, and go back
  when it returns, even on another port; pinned workspaces follow their
  monitor
- closing the laptop lid turns its panel off when another monitor is on
- mirroring: `mirror = "eDP-1"` in a monitor's `[[output]]` shows that
  monitor's picture, scaled to fit, instead of a desktop of its own; or at
  run time, `meowm msg output HDMI-A-1 mirror eDP-1` (`mirror off` stops)
- modes a monitor doesn't list: `custom_mode = true` with `mode =
  "2560x1440@75"` (standard CVT timings), or exact timings with `modeline`
- every libinput setting, per device type and per device, re-applied when
  the config is saved
- VT switching with Ctrl+Alt+F1…F12; frames drawn only when something changed

Desktop tools:
- panels, docks and wallpapers (layer shell: waybar, swaybg)
- screen lockers (swaylock). If the locker crashes the session stays
  locked; start a new one (see the default config) to get back in.
  swaylock checks your password through PAM, so it needs a
  `/etc/pam.d/swaylock`; without one every password is refused. On NixOS:
  `security.pam.services.swaylock = {};`
- screenshots and screen recording (grim, wf-recorder), and screen sharing
  in OBS, browsers and calls through the portal (see below)
- clipboard managers, task bars that list, focus and close windows,
  wlr-randr / wdisplays / kanshi for monitor changes
- games: pointer lock and relative motion; touchpad gestures reach apps
- idle notification and inhibition, shortcut capture for VMs, sandboxed
  (Flatpak) apps kept away from the privileged protocols above
- input methods (fcitx5, ibus) for apps that support text-input-v3, with
  the candidate list under the text cursor; virtual keyboards (wtype)

Looks and feel:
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
  show its workspaces side by side. Click a window to go to it or a
  workspace to switch to it, scroll to move between workspaces, Escape or
  Enter to go back (`[overview]`)
- workspaces stacked vertically (or side by side: `[layout]
  workspace_direction`), for switching and in the overview
- dynamic workspaces: only the ones in use, plus one empty one after them,
  can be reached and show in the bar; one emptied between used ones closes
  and the ones after it move up (`[layout] dynamic_workspaces`, on by
  default; `workspaces` is then the most there can be)
- touchpads tap to click and scroll naturally unless set otherwise
  (`[input.touchpad]`)
- touchpad: a 3-finger swipe moves between workspaces, following the
  fingers; a quick flick switches, a slow partial drag snaps back, and the
  ends stretch like a rubber band (`[gestures.workspace_swipe]`)
- bindings for touchpad swipes, pinches and holds, the mouse wheel and
  mouse buttons, in `[binds]` like keys (`Mod+WheelScrollDown`,
  `Mod+MouseMiddle`, `swipe:4:up`, `pinch:3:in`, `hold:4`). Gestures nothing
  is bound to still reach apps, so pinch-zoom in browsers keeps working
- dragging a window lifts it: it shrinks a little and turns slightly
  see-through, and settles back when dropped (`animations.window_drag`)

Built in (no helper programs needed):
- volume, mute, mic mute, media and brightness keys, with a small popup
  showing the level (`[osd]`). Volume goes through PulseAudio/PipeWire,
  media keys to the most relevant MPRIS player, brightness through logind
  (no root, no brightnessctl)
- wallpaper (`[wallpaper]`, or per monitor in `[[output]]`): fill, fit,
  stretch, center or tile
- screenshots of an area, a window, a monitor or all monitors, saved as
  PNG to `~/Pictures/Screenshots` and/or copied to the clipboard, with a
  notification saying where it went (`[screenshot]`). Picking an area
  freezes every monitor: drag a rectangle (across monitors too), click a
  window or a monitor, or press A for all of them; then choose Copy, Save
  or Copy & save in the toolbar (or C, S, Enter). Escape cancels.
  `screenshot region copy` (and `save`) skip the toolbar
- idle (`[idle]`, off by default): dim, then lock, then turn the monitors
  off, then suspend; apps playing video hold it off. Optionally lock
  before the computer sleeps. Mind the swaylock PAM note above before
  turning locking on
- X11 apps through xwayland-satellite, started only when the first X11 app
  opens (`[xwayland]`); apps meowm starts get `DISPLAY`

The shell (`meowm-shell`, configured in `[shell]` of the same file):
- a bar on every monitor (or the ones listed): workspaces (click to switch,
  scroll to step), the layout (click or scroll to change it), the focused
  window's title and a clock. Modules go left, center or right
  (`[shell.bar]`); colors in `[shell.theme]`, font and size in `[shell]`
- drawn by its own small toolkit (`meowm-ui`), on the CPU, at each
  monitor's exact fractional scale; it changes with the config file
- readable by screen readers (Orca, through AT-SPI): every bar, panel,
  popup and the launcher list their buttons, switches, sliders and text,
  and the screen reader can press them
- a separate process, so a crash in it never takes windows down: meowm
  starts it, restarts it if it exits (waiting longer each time if it keeps
  crashing) and stops it with `enable = false`. On a TTY its log is
  `~/.local/state/meowm/meowm-shell.log`
- panels, opened from their bar icons (click outside or Escape closes
  them):
  - battery: level, time left, the power mode (power-profiles-daemon's
    profiles, or auto-cpufreq's: see [Power modes](#power-modes)), and a
    conservation mode switch on laptops
    whose battery can stop charging early (through UPower 1.90 or later)
    (`[shell.battery]`)
  - power: lock, log out, suspend, hibernate, reboot, power off, asking
    first for the ones that end the session (`[shell.power]`)
  - audio: output and input volume and mute, the default devices, and the
    volume of each app; scroll on the icon to change the volume, right
    click to mute (`[shell.audio]`)
  - network: Wi-Fi on and off, networks to join (asking for the password
    in the panel), wired status; NetworkManager's password requests show
    up here too (`[shell.network]`)
  - Bluetooth: on and off, devices to connect and pair (codes are
    confirmed in the panel), with their battery level; right click a device
    for its options: connect or disconnect, trust, and forget (after a
    yes) (`[shell.bluetooth]`)
- a settings window (`meowm-settings`, the `settings` action, Mod+S, or
  "Settings" in the launcher): sound (devices, and each app's volume and
  which output it plays on), power (profile, battery conservation, when to
  dim, lock, turn the screen off and suspend), network, Bluetooth,
  keyboard, touchpad and mouse (repeat delay and rate, tap to click,
  natural scrolling, speeds) and workspaces and windows (dynamic
  workspaces, direction, layout, gaps, focus follows mouse). Preferences
  are written into your meowm.toml, keeping its comments, and apply at
  once
- a tray for apps' icons (StatusNotifierItem, as Discord, Steam, Telegram
  or nm-applet use): click one, right click for its menu (submenus open in
  place), scroll on it. Icons come from the app, or by name from your icon
  theme (`[shell.tray]`). The shell is the tray's watcher, unless another
  bar already is; then it shows that one's icons
- notifications: the shell is the notification daemon. Popups show in a
  corner of the focused monitor (`position`, `output`) for a few seconds,
  longer while the pointer is on them; clicking one runs its default
  action, its buttons run theirs. The bell in the bar counts the unread
  ones and opens the notification center (the last 50, with a clear
  button); right click it for do-not-disturb, which lets only critical
  ones pop up (`[shell.notifications]`). Errors in the config file show
  up as a notification too, until fixed. Turn it off to keep using mako or
  dunst
- an app launcher (Mod+R): type to search the installed apps (by name,
  description, keywords or command; fuzzy), Up/Down or Tab to move, Enter
  or a click to start one. Apps you start often and lately come first
  (`[shell.launcher]`)
- waybar and other layer-shell bars still work; turn the built-in one off
  with `[shell] enable = false`

IPC: `meowm msg` talks to the running meowm, e.g. `meowm msg windows`,
`meowm msg action focus-monitor eDP-1`,
`meowm msg action workspace 3`, `meowm msg output eDP-1 scale 1.25`,
`meowm msg output dump` (the current monitor layout as config) and
`meowm msg subscribe` (JSON events for scripts and bars). Add `--json` for
raw replies. Monitor changes made this way, or with wlr-randr, last until
the config is reloaded.

## Development

Everything builds inside the flake's dev shell:

```sh
nix develop
cargo run -p meowm            # opens meowm as a window in the current session
cargo test --workspace
```

meowm logs the socket it listens on (`WAYLAND_DISPLAY=wayland-N`). To start an
app inside it, either use a keybinding or run:

```sh
WAYLAND_DISPLAY=wayland-2 kitty
```

Logging is controlled with `RUST_LOG`; the default is
`meowm=info,smithay=warn`. Use `RUST_LOG=meowm=debug` for more detail.

### On a TTY

Switch to a free VT (Ctrl+Alt+F3), log in, and run `meowm` from the dev
shell or the built package. It needs logind (or seatd) for access to the
GPU and input devices. Logs also go to `$XDG_STATE_HOME/meowm/meowm.log`
(usually `~/.local/state/meowm/meowm.log`), and the previous run's to
`meowm.log.old`. Super+Shift+E quits, and Ctrl+Alt+F1…F12 always switch VTs.

`meowm outputs` lists connected monitors with the names `[[output]]`
accepts and their modes. It only reads, so it's safe to run anywhere.

`--session` is for starting meowm from a display manager: it shares
`WAYLAND_DISPLAY` with systemd and D-Bus so portals can find it. Leave it
off while testing next to another desktop, or that desktop's services
would follow meowm instead. With it, meowm also restarts
xdg-desktop-portal if it was already running, so it serves meowm.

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

On NixOS the flake's module does all of it:

```nix
# flake inputs: meowm.url = "path:/path/to/meowm";
imports = [ inputs.meowm.nixosModules.default ];
programs.meowm.enable = true;
```

Elsewhere, install xdg-desktop-portal-wlr, put `meowm-portals.conf` in
`~/.config/xdg-desktop-portal/`, and copy the `.ini` to
`~/.config/xdg-desktop-portal-wlr/meowm`.

## Configuration

meowm reads `~/.config/meowm/meowm.toml`, or the file given with `--config`.
A missing file means the defaults, and every setting is optional. Changes
apply as soon as you save. If the new file has an error, meowm keeps the old
config and logs the line and column.

```sh
meowm default-config > ~/.config/meowm/meowm.toml   # fully commented defaults
meowm validate                                      # check a config without starting
```

## Default keys

`Mod` is Super on a TTY and Alt when nested, so it doesn't clash with the
host's bindings. Both are configurable (`general.mod_key`,
`general.mod_key_nested`).

| Keys | Action |
|---|---|
| Mod+Return | terminal (`general.terminal`, default kitty) |
| Mod+Q | close window |
| Mod+H/J/K/L or arrows | focus |
| Mod+Ctrl+H/J/K/L | move window |
| Mod+Shift+Return | swap with master |
| Mod+1…9 | go to workspace |
| Mod+Shift+1…9 | move window to workspace |
| Mod+Tab | previous workspace |
| Mod+wheel / Mod+Ctrl+wheel | next or previous workspace / move window there |
| 3-finger swipe | next or previous workspace |
| Mod+V | toggle floating |
| Mod+F | toggle fullscreen |
| Mod+Space / Mod+Shift+Space | next / previous layout |
| Mod+Minus / Mod+Equal | shrink / grow master |
| Mod+Comma / Mod+Period | more / fewer masters |
| Mod+left drag / Mod+right drag | tiled: swap places / move the master split; floating: move / resize |
| Print / Alt+Print / Ctrl+Print | screenshot a region / window / monitor |
| Mod+Alt+L | lock (`idle.locker`) |
| Mod+R | app launcher |
| Mod+N / Mod+Shift+N | notification center / close the popups |
| Mod+Ctrl+N | do-not-disturb on or off |
| Mod+Ctrl+R | power menu |
| volume, media and brightness keys | what they say, also when locked |
| Mod+Shift+R | reload config |
| Mod+Shift+E | quit |

## Layout

- `crates/meowm`: the compositor
  - `layout/`: pure tiling logic, unit tested without Wayland
  - `handlers/`: Wayland protocols
  - `input/`: keys, pointer, grabs, touchpad gestures
  - `backend/`: winit (nested) and udev (TTY)
  - `anim.rs`, `animations.rs`, `closing.rs`: the animation engine and what
    it animates
  - `render.rs`, `shaders.rs`: what gets drawn, rounded corners and shadows
  - `services.rs` (audio, MPRIS, brightness, sleep on worker threads),
    `osd.rs`, `idle.rs`, `wallpaper.rs`, `screenshot.rs`, `xwayland.rs`:
    the built-ins
- `crates/meowm-config`: the config schema, defaults and validation
- `crates/meowm-ipc`: actions shared by keybindings and IPC, and the IPC
  protocol
- `crates/meowm-ui`: the shell's toolkit: text (cosmic-text), shapes
  (tiny-skia), views laid out into scenes of draw ops and click regions
- `crates/meowm-shell`: the bar: Wayland layer surfaces per monitor
  (smithay-client-toolkit), state from IPC events
- `resources/default-config.toml`: the commented default config, embedded in
  the binary
