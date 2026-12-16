# meowm

A fast, minimal, dynamic-tiling Wayland compositor written in Rust on
[Smithay](https://github.com/Smithay/smithay). See [docs/plan.md](docs/plan.md)
for the full design and milestones.

## Status

Milestones 1 (nested), 2 (real hardware, on a TTY), 3 (desktop protocols
and IPC), 4 (animations, visuals and gestures) and 5 (built-ins) are done.
Milestone 6 (the shell: a bar of meowm's own) is built and needs testing on
a TTY.

Windows and layout:
- xdg-shell windows, popups and dialogs, with server-side borders
- layouts per workspace: master-stack, monocle, grid and centered-master
- floating toggle, plus Mod+drag: tiled windows trade places (left) or move
  the master split (right), floating ones move or resize; set
  `drag_tiled = "float"` to float tiles when dragged instead
- fullscreen
- workspaces 1–9 per monitor
- focus follows the mouse, across monitors too; when a binding focuses
  another monitor the pointer jumps there (`general.focus_follows_mouse`,
  `general.warp_pointer`)
- keybindings and window rules
- a TOML config that reloads when you save it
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
- screenshots and screen recording (grim, wf-recorder, the wlr portal)
- clipboard managers, task bars that list, focus and close windows,
  wlr-randr / wdisplays / kanshi for monitor changes
- games: pointer lock and relative motion; touchpad gestures reach apps
- idle notification and inhibition, shortcut capture for VMs, sandboxed
  (Flatpak) apps kept away from the privileged protocols above

Looks and feel:
- animations for windows opening, closing, moving and resizing, workspace
  switches and the focus ring. Each is a spring or an easing curve
  (`[animations]`); springs keep their speed when the target changes
  midway, and `slowdown` scales them all
- rounded corners (`decoration.corner_radius`), borders that follow them,
  and soft shadows (`[decoration.shadow]`)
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
- screenshots of a region, a window or a monitor, saved as PNG and copied
  to the clipboard (`[screenshot]`). Picking a region freezes the screen;
  drag a rectangle, click a window or a monitor, Enter or Space for the
  whole monitor, Escape to cancel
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
- a separate process, so a crash in it never takes windows down: meowm
  starts it, restarts it if it exits (waiting longer each time if it keeps
  crashing) and stops it with `enable = false`. On a TTY its log is
  `~/.local/state/meowm/meowm-shell.log`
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
would follow meowm instead.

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
