//! The settings window's pages. Live things (sound, Bluetooth, power) act
//! at once; preferences are written into meowm.toml (`Msg::SetConfig`).

use std::{rc::Rc, time::Duration};

use meowm_config::{AccelProfile, Config, SwipeAxis, WallpaperMode};
use meowm_ipc::LayoutKind;
use meowm_ui::{Align, Button, Icon, Node, Slider, Stack, Toggle};

use super::{
    Look,
    audio::{device_list, speaker, volume_row},
    battery_panel, bluetooth_panel, layout_symbol, network_panel,
};
use crate::{
    config_edit::Setting,
    default_apps::{self as defaults, Kind},
    model::{Model, Msg, SettingsPage},
    services::apps::DesktopApp,
    services::audio::AudioCommand,
    wallpapers::{self, expand, tilde},
};

const PAD: f32 = 24.0;
/// Sidebar keys, apart from the pages'.
const SIDEBAR_KEYS: u64 = 1 << 40;

impl SettingsPage {
    pub const ALL: [Self; 8] = [
        Self::Sound,
        Self::Power,
        Self::Network,
        Self::Bluetooth,
        Self::Wallpaper,
        Self::Apps,
        Self::Input,
        Self::Workspaces,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Sound => "Sound",
            Self::Power => "Power",
            Self::Network => "Network",
            Self::Bluetooth => "Bluetooth",
            Self::Wallpaper => "Display",
            Self::Apps => "Default apps",
            Self::Input => "Keyboard, touchpad & mouse",
            Self::Workspaces => "Workspaces & windows",
        }
    }

    /// Its name in the page list.
    fn short(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Workspaces => "Workspaces",
            _ => self.title(),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Sound => Icon::Speaker {
                level: 2,
                muted: false,
            },
            Self::Power => Icon::Bolt,
            Self::Network => Icon::Wifi { bars: 4 },
            Self::Bluetooth => Icon::Bluetooth,
            Self::Wallpaper => Icon::Picture,
            Self::Apps => Icon::AppWindow,
            Self::Input => Icon::Keyboard,
            Self::Workspaces => Icon::Grid,
        }
    }
}

/// The page list.
pub fn settings_sidebar(model: &Model, look: &Look) -> Node<Msg> {
    let mut rows = vec![
        Node::label("Settings", look.sized(1.3, look.fg, true)),
        Node::Space(0.0, 8.0),
    ];
    for (i, page) in SettingsPage::ALL.into_iter().enumerate() {
        let on = model.settings_page == page;
        let color = if on { look.fg } else { look.dim };
        let mut b = Button::new(
            Node::row(
                vec![
                    Node::icon(page.icon(), 16.0, if on { look.accent } else { look.dim }),
                    Node::shrinking(page.short(), look.style(color, on)),
                ],
                10.0,
            ),
            SIDEBAR_KEYS + i as u64,
        );
        b.on_click = (!on).then_some(Msg::SettingsPage(page));
        b.background = on.then_some(look.surface);
        b.hover = (!on).then_some(look.hover);
        b.padding = (10.0, 8.0);
        b.radius = look.radius;
        b.align = Align::Start;
        rows.push(Node::button(b));
    }
    Node::Column(Stack::new(rows, 4.0).padding(14.0).align(Align::Start))
}

/// The chosen page, `width` logical pixels wide.
pub fn settings_page(model: &Model, config: &Config, look: &Look, width: f32) -> Node<Msg> {
    let page = model.settings_page;
    let mut rows = vec![Node::label(page.title(), look.sized(1.5, look.fg, true))];
    match page {
        SettingsPage::Sound => sound(model, look, &mut rows),
        SettingsPage::Power => {
            rows.push(battery_panel(model, config, look));
            idle(config, look, &mut rows);
        }
        SettingsPage::Network => rows.push(network_panel(model, config, look)),
        SettingsPage::Bluetooth => rows.push(bluetooth_panel(model, config, look)),
        SettingsPage::Wallpaper => {
            night_light(config, look, &mut rows);
            section(look, &mut rows, "Wallpaper");
            wallpaper(model, config, look, width, &mut rows);
        }
        SettingsPage::Apps => default_apps(model, config, look, &mut rows),
        SettingsPage::Input => input(config, look, &mut rows),
        SettingsPage::Workspaces => workspaces(config, look, &mut rows),
    }
    Node::Column(Stack::new(rows, 10.0).padding(PAD).align(Align::Start))
}

fn section(look: &Look, rows: &mut Vec<Node<Msg>>, title: &str) {
    rows.push(Node::Space(0.0, 6.0));
    rows.push(Node::label(title, look.sized(0.92, look.accent, true)));
}

fn note(look: &Look, text: &str) -> Node<Msg> {
    Node::shrinking(text, look.sized(0.9, look.dim, false))
}

/// A title, with a line under it, on the left of a control.
fn labeled(look: &Look, title: &str, subtitle: Option<&str>, control: Node<Msg>) -> Node<Msg> {
    let mut text = vec![Node::shrinking(title, look.style(look.fg, false))];
    if let Some(s) = subtitle {
        text.push(note(look, s));
    }
    Node::row(vec![Node::column(text, 2.0), Node::Fill, control], 16.0)
}

fn toggle(
    look: &Look,
    key: u64,
    title: &str,
    subtitle: Option<&str>,
    on: bool,
    msg: Msg,
) -> Node<Msg> {
    labeled(
        look,
        title,
        subtitle,
        Node::Toggle(Toggle {
            on,
            key,
            on_click: msg,
            accent: look.accent,
            off: look.surface,
            knob: look.fg,
        }),
    )
}

fn small(look: &Look, text: &str, key: u64, msg: Option<Msg>, chosen: bool) -> Node<Msg> {
    let color = match (chosen, msg.is_some()) {
        (true, _) => look.panel,
        (false, true) => look.fg,
        (false, false) => look.dim,
    };
    let mut b = Button::new(Node::label(text, look.style(color, chosen)), key);
    b.background = Some(if chosen { look.accent } else { look.surface });
    b.hover = (!chosen && msg.is_some()).then_some(look.hover);
    b.on_click = if chosen { None } else { msg };
    b.padding = (10.0, 5.0);
    b.radius = look.radius;
    Node::button(b)
}

/// − value +, each step a new value written to the config.
#[allow(clippy::too_many_arguments)]
fn stepper(
    look: &Look,
    key: u64,
    title: &str,
    subtitle: Option<&str>,
    shown: String,
    down: Option<Msg>,
    up: Option<Msg>,
) -> Node<Msg> {
    let mut value = Button::new(Node::label(shown, look.style(look.fg, true)), key + 1);
    value.min_width = 72.0;
    value.padding = (0.0, 0.0);
    labeled(
        look,
        title,
        subtitle,
        Node::row(
            vec![
                small(look, "−", key, down, false),
                Node::button(value),
                small(look, "+", key + 2, up, false),
            ],
            6.0,
        ),
    )
}

/// Buttons for each choice, the current one lit.
fn choices(look: &Look, key: u64, options: Vec<(String, bool, Msg)>) -> Node<Msg> {
    Node::row(
        options
            .into_iter()
            .enumerate()
            .map(|(i, (label, on, msg))| small(look, &label, key + i as u64, Some(msg), on))
            .collect(),
        6.0,
    )
}

fn set(keys: &'static [&'static str], value: Setting) -> Msg {
    Msg::SetConfig(keys, value)
}

fn sound(model: &Model, look: &Look, rows: &mut Vec<Node<Msg>>) {
    let Some(audio) = &model.audio else {
        rows.push(note(look, "No sound server"));
        return;
    };
    section(look, rows, "Output");
    if let Some(sink) = audio.sink() {
        let name = sink.name.clone();
        rows.push(volume_row(
            look,
            10,
            speaker(sink.volume, sink.muted),
            sink.volume,
            sink.muted,
            Msg::Audio(AudioCommand::SinkMute(name.clone(), !sink.muted)),
            Rc::new(move |v| Msg::Audio(AudioCommand::SinkVolume(name.clone(), v))),
        ));
    } else {
        rows.push(note(look, "No speakers"));
    }
    rows.extend(device_list(
        look,
        100,
        &audio.sinks,
        audio.default_sink.as_deref(),
        AudioCommand::DefaultSink,
    ));

    if !audio.sources.is_empty() {
        section(look, rows, "Input");
        if let Some(source) = audio.source() {
            let name = source.name.clone();
            rows.push(volume_row(
                look,
                20,
                Icon::Mic {
                    muted: source.muted,
                },
                source.volume,
                source.muted,
                Msg::Audio(AudioCommand::SourceMute(name.clone(), !source.muted)),
                Rc::new(move |v| Msg::Audio(AudioCommand::SourceVolume(name.clone(), v))),
            ));
        }
        rows.extend(device_list(
            look,
            200,
            &audio.sources,
            audio.default_source.as_deref(),
            AudioCommand::DefaultSource,
        ));
    }

    section(look, rows, "Applications");
    if audio.streams.is_empty() {
        rows.push(note(look, "No app is playing sound"));
    }
    for (n, s) in audio.streams.iter().enumerate() {
        let key = 1000 + n as u64 * 100;
        let mut title = vec![Node::shrinking(s.app.clone(), look.style(look.fg, true))];
        if !s.title.is_empty() && s.title != s.app {
            title.push(note(look, &s.title));
        }
        rows.push(Node::column(title, 2.0));
        let index = s.index;
        rows.push(volume_row(
            look,
            key,
            speaker(s.volume, s.muted),
            s.volume,
            s.muted,
            Msg::Audio(AudioCommand::StreamMute(index, !s.muted)),
            Rc::new(move |v| Msg::Audio(AudioCommand::StreamVolume(index, v))),
        ));
        // Where it plays: one button per speaker.
        if audio.sinks.len() > 1 {
            let options = audio
                .sinks
                .iter()
                .map(|d| {
                    (
                        super::cut(&d.description, 28),
                        d.index == s.sink,
                        Msg::Audio(AudioCommand::MoveStream(index, d.name.clone())),
                    )
                })
                .collect();
            rows.push(Node::row(
                vec![note(look, "Plays on"), choices(look, key + 10, options)],
                10.0,
            ));
        }
    }
}

/// The idle steps.
const IDLE_STEPS: [(&str, &[&str], &str); 4] = [
    ("Dim the screen", &["idle", "dim"], "dim"),
    ("Lock", &["idle", "lock"], "lock"),
    ("Turn the screen off", &["idle", "screen_off"], "screen_off"),
    ("Suspend", &["idle", "suspend"], "suspend"),
];
/// Where an idle slider stops, in minutes; past the last one is never.
const IDLE_STOPS: [u64; 14] = [1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 240];

fn idle(config: &Config, look: &Look, rows: &mut Vec<Node<Msg>>) {
    section(look, rows, "When idle");
    rows.push(note(
        look,
        "After this long without input (videos can hold it off)",
    ));
    let current = |field: &str| -> Option<Duration> {
        let i = &config.idle;
        match field {
            "dim" => i.dim,
            "lock" => i.lock,
            "screen_off" => i.screen_off,
            _ => i.suspend,
        }
    };
    // The stops, then "Never" at the far right.
    let last = IDLE_STOPS.len() as f32;
    for (n, (title, keys, field)) in IDLE_STEPS.into_iter().enumerate() {
        let now = current(field).map(|d| d.as_secs());
        let (shown, at) = match now {
            None => ("Never".to_owned(), 1.0),
            Some(s) => {
                // A time set by hand sits at the nearest stop.
                let i = IDLE_STOPS
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, m)| (*m * 60).abs_diff(s))
                    .map_or(0, |(i, _)| i);
                let shown = if s % 60 == 0 {
                    minutes_label(s / 60)
                } else {
                    format!("{s} s")
                };
                (shown, i as f32 / last)
            }
        };
        rows.push(slider_row(
            look,
            5000 + n as u64 * 20,
            title,
            None,
            shown,
            at,
            move |f| {
                let i = (f * last).round() as usize;
                let value = match IDLE_STOPS.get(i) {
                    None => Setting::Unset,
                    Some(m) if m % 60 == 0 => Setting::Str(format!("{}h", m / 60)),
                    Some(m) if *m > 60 => Setting::Str(format!("{}h{}m", m / 60, m % 60)),
                    Some(m) => Setting::Str(format!("{m}m")),
                };
                Msg::DragConfig(keys, value)
            },
        ));
    }
    let amount = config.idle.dim_amount;
    rows.push(slider_row(
        look,
        5090,
        "How dark dimming gets",
        None,
        format!("{}%", (amount * 100.0).round()),
        amount as f32,
        |f| {
            // In steps of 5%, never all black.
            let v = (f64::from(f) * 20.0).round().clamp(1.0, 19.0) / 20.0;
            Msg::DragConfig(&["idle", "dim_amount"], Setting::Float(v))
        },
    ));
    rows.push(toggle(
        look,
        5100,
        "Lock before sleeping",
        Some("So the computer wakes up locked"),
        config.idle.lock_before_sleep,
        set(
            &["idle", "lock_before_sleep"],
            Setting::Bool(!config.idle.lock_before_sleep),
        ),
    ));
}

/// The terminal, then what opens each kind of link and file.
fn default_apps(model: &Model, config: &Config, look: &Look, rows: &mut Vec<Node<Msg>>) {
    rows.push(note(
        look,
        "What Mod+Return starts, and what opens links, folders and files",
    ));
    if let Some(err) = &model.default_apps.error {
        rows.push(Node::shrinking(
            err.clone(),
            look.sized(0.9, look.warning, false),
        ));
    }

    section(look, rows, "Terminal");
    let terminal = config.general.terminal_command();
    let current = defaults::program(&terminal);
    let terminals: Vec<&DesktopApp> = model
        .apps
        .iter()
        .filter(|a| defaults::is_terminal(a))
        .collect();
    let listed = app_list(look, 20_000, &terminals, rows, |a| {
        let command = defaults::terminal_command(a);
        let chosen = current.is_some() && defaults::program(&command) == current;
        (chosen, set(&["general", "terminal"], Setting::Str(command)))
    });
    if !listed {
        rows.push(note(look, &format!("Now: {terminal}")));
    }

    for (n, kind) in Kind::ALL.into_iter().enumerate() {
        section(look, rows, kind.title());
        let chosen = model.default_apps.chosen(kind);
        let apps: Vec<&DesktopApp> = model
            .apps
            .iter()
            .filter(|a| kind.offered_by(&a.mime_types))
            .collect();
        if apps.is_empty() {
            rows.push(note(look, "No installed app opens these"));
            continue;
        }
        let listed = app_list(look, 21_000 + n as u64 * 1000, &apps, rows, |a| {
            (
                chosen == Some(a.id.as_str()),
                Msg::SetDefaultApp(kind, a.id.clone()),
            )
        });
        if !listed {
            // By name when it's an app the launcher knows.
            let name = |id: &str| {
                model
                    .apps
                    .iter()
                    .find(|a| a.id == id)
                    .map_or_else(|| id.to_owned(), |a| a.name.clone())
            };
            let text = match (chosen, model.default_apps.fallback(kind)) {
                (Some(id), _) => format!("Now: {}", name(id)),
                (None, Some(id)) => format!("None chosen: {} opens these for now", name(id)),
                (None, None) => "None chosen yet".to_owned(),
            };
            rows.push(note(look, &text));
        }
    }
}

/// Apps to pick one of, the chosen one checked; `pick` says whether an app
/// is chosen and what clicking it does. True if the chosen one is listed.
fn app_list(
    look: &Look,
    key: u64,
    apps: &[&DesktopApp],
    rows: &mut Vec<Node<Msg>>,
    pick: impl Fn(&DesktopApp) -> (bool, Msg),
) -> bool {
    const ICON: f32 = 20.0;
    let mut listed = false;
    for (i, app) in apps.iter().enumerate() {
        let (chosen, msg) = pick(app);
        listed |= chosen;
        let mark = if chosen {
            Node::icon(Icon::Check, 16.0, look.accent)
        } else {
            Node::Space(16.0, 16.0)
        };
        let icon = match &app.icon {
            Some(image) => Node::image(image.clone(), ICON),
            None => Node::Space(ICON, ICON),
        };
        let color = if chosen { look.fg } else { look.dim };
        let mut b = Button::new(
            Node::row(
                vec![
                    mark,
                    icon,
                    Node::shrinking(app.name.clone(), look.style(color, chosen)),
                ],
                10.0,
            ),
            key + i as u64,
        );
        b.on_click = (!chosen).then_some(msg);
        b.padding = (8.0, 5.0);
        b.hover = (!chosen).then_some(look.hover);
        b.radius = look.radius;
        b.align = Align::Start;
        rows.push(Node::button(b));
    }
    listed
}

fn input(config: &Config, look: &Look, rows: &mut Vec<Node<Msg>>) {
    let kb = &config.input.keyboard;
    section(look, rows, "Keyboard");
    let delay = kb.repeat_delay;
    rows.push(stepper(
        look,
        100,
        "Repeat delay",
        Some("How long a key is held before it repeats"),
        format!("{delay} ms"),
        (delay > 100).then(|| {
            set(
                &["input", "keyboard", "repeat_delay"],
                Setting::Int(i64::from(delay.saturating_sub(50).max(100))),
            )
        }),
        (delay < 2000).then(|| {
            set(
                &["input", "keyboard", "repeat_delay"],
                Setting::Int(i64::from((delay + 50).min(2000))),
            )
        }),
    ));
    let rate = kb.repeat_rate;
    rows.push(stepper(
        look,
        110,
        "Repeat rate",
        Some("Repeats per second; 0 turns repeating off"),
        format!("{rate}/s"),
        (rate > 0).then(|| {
            set(
                &["input", "keyboard", "repeat_rate"],
                Setting::Int(i64::from(rate.saturating_sub(5))),
            )
        }),
        (rate < 100).then(|| {
            set(
                &["input", "keyboard", "repeat_rate"],
                Setting::Int(i64::from((rate + 5).min(100))),
            )
        }),
    ));

    let tp = config
        .input
        .settings_for(meowm_config::DeviceKind::Touchpad, "");
    section(look, rows, "Touchpad");
    let bools: [(&str, Option<&str>, &'static [&'static str], bool); 4] = [
        (
            "Tap to click",
            Some("A tap clicks; two fingers right-click"),
            &["input", "touchpad", "tap"],
            tp.tap.unwrap_or(true),
        ),
        (
            "Natural scrolling",
            Some("The page follows the fingers"),
            &["input", "touchpad", "natural_scroll"],
            tp.natural_scroll.unwrap_or(true),
        ),
        (
            "Tap and drag",
            Some("Tap, then hold the finger down to drag"),
            &["input", "touchpad", "tap_drag"],
            tp.tap_drag.unwrap_or(true),
        ),
        (
            "Off while typing",
            None,
            &["input", "touchpad", "disable_while_typing"],
            tp.disable_while_typing.unwrap_or(true),
        ),
    ];
    for (i, (title, sub, keys, on)) in bools.into_iter().enumerate() {
        rows.push(toggle(
            look,
            200 + i as u64,
            title,
            sub,
            on,
            set(keys, Setting::Bool(!on)),
        ));
    }
    speed(
        look,
        220,
        rows,
        "Pointer speed",
        &["input", "touchpad", "accel_speed"],
        tp.accel_speed,
    );
    let factor = tp.scroll_factor.unwrap_or(1.0);
    rows.push(stepper(
        look,
        230,
        "Scrolling speed",
        None,
        format!("{factor:.1}×"),
        (factor > 0.25).then(|| {
            set(
                &["input", "touchpad", "scroll_factor"],
                Setting::Float((factor - 0.1).max(0.2)),
            )
        }),
        (factor < 5.0).then(|| {
            set(
                &["input", "touchpad", "scroll_factor"],
                Setting::Float((factor + 0.1).min(5.0)),
            )
        }),
    ));

    let mouse = &config.input.mouse;
    section(look, rows, "Mouse");
    let natural = mouse.natural_scroll.unwrap_or(false);
    rows.push(toggle(
        look,
        300,
        "Natural scrolling",
        None,
        natural,
        set(
            &["input", "mouse", "natural_scroll"],
            Setting::Bool(!natural),
        ),
    ));
    let flat = mouse.accel_profile == Some(AccelProfile::Flat);
    rows.push(toggle(
        look,
        301,
        "Steady speed",
        Some("No acceleration: the pointer moves as far as the mouse"),
        flat,
        set(
            &["input", "mouse", "accel_profile"],
            Setting::Str(if flat { "adaptive" } else { "flat" }.into()),
        ),
    ));
    speed(
        look,
        320,
        rows,
        "Pointer speed",
        &["input", "mouse", "accel_speed"],
        mouse.accel_speed,
    );
}

/// A −1..1 pointer speed in tenths.
fn speed(
    look: &Look,
    key: u64,
    rows: &mut Vec<Node<Msg>>,
    title: &str,
    keys: &'static [&'static str],
    value: Option<f64>,
) {
    let v = value.unwrap_or(0.0);
    let tenths = (v * 10.0).round() as i64;
    rows.push(stepper(
        look,
        key,
        title,
        None,
        format!("{:+.1}", tenths as f64 / 10.0),
        (tenths > -10).then(|| set(keys, Setting::Float((tenths - 1) as f64 / 10.0))),
        (tenths < 10).then(|| set(keys, Setting::Float((tenths + 1) as f64 / 10.0))),
    ));
}

const WALLPAPER_MODES: [(WallpaperMode, &str, &str); 5] = [
    (WallpaperMode::Fill, "fill", "Fill"),
    (WallpaperMode::Fit, "fit", "Fit"),
    (WallpaperMode::Stretch, "stretch", "Stretch"),
    (WallpaperMode::Center, "center", "Center"),
    (WallpaperMode::Tile, "tile", "Tile"),
];

/// A picture's place, while its thumbnail is being made (or `pic`).
fn thumb_or_blank(look: &Look, pic: Option<&meowm_ui::Image>, w: f32, h: f32) -> Node<Msg> {
    match pic {
        Some(image) => Node::picture(image.clone(), w, h, look.radius),
        None => {
            let mut b = Button::new(Node::Space(w, h), 0);
            b.background = Some(look.surface);
            b.radius = look.radius;
            b.padding = (0.0, 0.0);
            Node::button(b)
        }
    }
}

fn wallpaper(model: &Model, config: &Config, look: &Look, width: f32, rows: &mut Vec<Node<Msg>>) {
    let picker = &model.wallpapers;
    let current = config.wallpaper.path.as_deref().map(expand);
    let thumb = |p: &std::path::Path| picker.thumbs.get(p).cloned().flatten();

    // What's set now.
    let (name, place) = match &current {
        Some(p) => (
            p.file_name()
                .map_or_else(|| tilde(p), |n| n.to_string_lossy().into_owned()),
            p.parent().map(tilde).unwrap_or_default(),
        ),
        None => ("None".into(), "Just the background color".into()),
    };
    let preview = match &current {
        Some(p) => thumb_or_blank(look, thumb(p).as_ref(), 224.0, 140.0),
        None => {
            let mut b = Button::new(Node::Space(224.0, 140.0), 0);
            b.background = Some(super::alpha(look.fg, 0x10));
            b.radius = look.radius;
            b.padding = (0.0, 0.0);
            Node::button(b)
        }
    };
    let mut info = vec![
        Node::shrinking(name, look.sized(1.1, look.fg, true)),
        note(look, &place),
        Node::Space(0.0, 8.0),
        Node::label("Fit to the screen", look.sized(0.9, look.dim, false)),
        choices(
            look,
            200,
            WALLPAPER_MODES
                .iter()
                .map(|&(mode, value, label)| {
                    (
                        label.into(),
                        config.wallpaper.mode == mode,
                        set(&["wallpaper", "mode"], Setting::Str(value.into())),
                    )
                })
                .collect(),
        ),
    ];
    if current.is_some() {
        info.push(Node::Space(0.0, 4.0));
        // In a row: a column would stretch it across.
        info.push(Node::row(
            vec![small(
                look,
                "Remove",
                210,
                Some(set(&["wallpaper", "path"], Setting::Unset)),
                false,
            )],
            0.0,
        ));
    }
    rows.push(Node::row(
        vec![
            preview,
            Node::Column(Stack::new(info, 4.0).align(Align::Start)),
        ],
        18.0,
    ));
    let own: Vec<&str> = config
        .output
        .iter()
        .filter(|o| o.wallpaper.is_some())
        .map(|o| o.name.as_str())
        .collect();
    if !own.is_empty() {
        rows.push(note(
            look,
            &format!(
                "Monitors with their own ([[output]] wallpaper) keep it: {}",
                own.join(", ")
            ),
        ));
    }

    // Pictures to choose from.
    section(look, rows, "Pictures");
    let add = small(
        look,
        "Add folder…",
        290,
        Some(Msg::AddWallpaperFolder),
        false,
    );
    if let Some(err) = &picker.note {
        rows.push(Node::shrinking(
            err.clone(),
            look.sized(0.9, look.warning, false),
        ));
    }
    if picker.folders.is_empty() {
        rows.push(note(
            look,
            "No picture folders: add one, or put pictures in ~/Pictures/Wallpapers",
        ));
        rows.push(Node::row(vec![add], 0.0));
        return;
    }
    let mut folders: Vec<Node<Msg>> = picker
        .folders
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let name = f
                .file_name()
                .map_or_else(|| tilde(f), |n| n.to_string_lossy().into_owned());
            small(
                look,
                &name,
                300 + i as u64,
                Some(Msg::WallpaperFolder(i)),
                i == picker.folder,
            )
        })
        .collect();
    folders.push(add);
    rows.push(Node::row(folders, 6.0));
    if let Some(f) = picker.folders.get(picker.folder) {
        let mut line = vec![note(look, &tilde(f))];
        // Only the ones added here can be taken out.
        if wallpapers::without_folder(config, f).is_some() {
            line.push(small(
                look,
                "Remove folder",
                291,
                Some(Msg::RemoveWallpaperFolder(f.clone())),
                false,
            ));
        }
        rows.push(Node::row(line, 10.0));
    }
    let files: Vec<_> = picker
        .files
        .iter()
        .filter(|p| !matches!(picker.thumbs.get(*p), Some(None)))
        .collect();
    if files.is_empty() {
        rows.push(note(look, "No pictures here (PNG, JPEG or WebP)"));
        return;
    }
    let inner = width - 2.0 * PAD;
    let gap = 12.0;
    // Each about 170 wide, as many as fit.
    let cols = ((inner + gap) / (170.0 + gap)).floor().clamp(2.0, 6.0);
    // A ring 3 pixels wide around each, lit on the chosen one.
    let w = ((inner - gap * (cols - 1.0)) / cols - 6.0).floor();
    let h = (w * 10.0 / 16.0).round();
    for (r, chunk) in files.chunks(cols as usize).enumerate() {
        let cells = chunk
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let chosen = current.as_ref() == Some(*p);
                let mut b = Button::new(
                    thumb_or_blank(look, thumb(p).as_ref(), w, h),
                    1000 + (r * cols as usize + i) as u64,
                );
                b.padding = (3.0, 3.0);
                b.radius = look.radius + 3.0;
                b.background = chosen.then_some(look.accent);
                b.hover = (!chosen).then_some(look.hover);
                b.on_click = (!chosen).then(|| set(&["wallpaper", "path"], Setting::Str(tilde(p))));
                Node::button(b)
            })
            .collect();
        rows.push(Node::row(cells, gap));
    }
}

fn workspaces(config: &Config, look: &Look, rows: &mut Vec<Node<Msg>>) {
    let l = &config.layout;
    section(look, rows, "Workspaces");
    rows.push(toggle(
        look,
        100,
        "Only workspaces in use",
        Some("Plus one empty one after them; emptied ones close"),
        l.dynamic_workspaces,
        set(
            &["layout", "dynamic_workspaces"],
            Setting::Bool(!l.dynamic_workspaces),
        ),
    ));
    let vertical = l.workspace_direction == SwipeAxis::Vertical;
    rows.push(labeled(
        look,
        "Direction",
        Some("How they slide, and stack in the overview"),
        choices(
            look,
            110,
            vec![
                (
                    "Vertical".into(),
                    vertical,
                    set(
                        &["layout", "workspace_direction"],
                        Setting::Str("vertical".into()),
                    ),
                ),
                (
                    "Horizontal".into(),
                    !vertical,
                    set(
                        &["layout", "workspace_direction"],
                        Setting::Str("horizontal".into()),
                    ),
                ),
            ],
        ),
    ));
    let n = l.workspaces;
    rows.push(stepper(
        look,
        120,
        if l.dynamic_workspaces {
            "At most"
        } else {
            "Workspaces per monitor"
        },
        None,
        n.to_string(),
        (n > 1).then(|| set(&["layout", "workspaces"], Setting::Int(i64::from(n - 1)))),
        (n < 20).then(|| set(&["layout", "workspaces"], Setting::Int(i64::from(n + 1)))),
    ));

    section(look, rows, "Windows");
    rows.push(labeled(
        look,
        "Layout for new workspaces",
        None,
        Node::Space(0.0, 0.0),
    ));
    rows.push(choices(
        look,
        200,
        LayoutKind::ALL
            .into_iter()
            .map(|k| {
                let name = k.to_string();
                (
                    format!("{}  {}", layout_symbol(&name), name.replace('-', " ")),
                    l.default == k,
                    set(&["layout", "default"], Setting::Str(name)),
                )
            })
            .collect(),
    ));
    rows.push(toggle(
        look,
        210,
        "Same layout everywhere",
        Some("Changing the layout changes it on every workspace"),
        l.global,
        set(&["layout", "global"], Setting::Bool(!l.global)),
    ));
    let gap = |key, title, keys: &'static [&'static str], v: u16| {
        stepper(
            look,
            key,
            title,
            None,
            format!("{v} px"),
            (v > 0).then(|| set(keys, Setting::Int(i64::from(v.saturating_sub(2))))),
            (v < 64).then(|| set(keys, Setting::Int(i64::from(v + 2)))),
        )
    };
    rows.push(gap(
        220,
        "Gaps between windows",
        &["layout", "gaps", "inner"],
        l.gaps.inner,
    ));
    rows.push(gap(
        230,
        "Gaps at the screen edges",
        &["layout", "gaps", "outer"],
        l.gaps.outer,
    ));
    rows.push(toggle(
        look,
        240,
        "No gaps for a single window",
        None,
        l.smart_gaps,
        set(&["layout", "smart_gaps"], Setting::Bool(!l.smart_gaps)),
    ));
    let ffm = config.general.focus_follows_mouse;
    rows.push(toggle(
        look,
        250,
        "Focus follows the mouse",
        Some("Windows get focus when the pointer moves onto them"),
        ffm,
        set(&["general", "focus_follows_mouse"], Setting::Bool(!ffm)),
    ));
}
/// The warmth slider's range, in kelvin: from no change to very warm.
const WARMEST_ON_SLIDER: u32 = 1500;

fn night_light(config: &Config, look: &Look, rows: &mut Vec<Node<Msg>>) {
    use meowm_config::{NEUTRAL_TEMPERATURE, Schedule};
    let nl = &config.night_light;
    section(look, rows, "Night light");
    rows.push(toggle(
        look,
        7000,
        "Night light",
        Some("Warmer colors, easier on the eyes at night"),
        nl.enable,
        set(&["night_light", "enable"], Setting::Bool(!nl.enable)),
    ));

    // Right is warmer: 0 is no change.
    let span = f64::from(NEUTRAL_TEMPERATURE - WARMEST_ON_SLIDER);
    let warmth = f64::from(NEUTRAL_TEMPERATURE.saturating_sub(nl.temperature)) / span;
    rows.push(slider_row(
        look,
        7010,
        "Warmth",
        None,
        format!("{} K", nl.temperature),
        warmth as f32,
        move |f| {
            let k = f64::from(NEUTRAL_TEMPERATURE) - f64::from(f) * span;
            // In steps of 100 K.
            let k = ((k / 100.0).round() * 100.0) as i64;
            Msg::DragConfig(&["night_light", "temperature"], Setting::Int(k))
        },
    ));

    let schedule = |s: Schedule| {
        set(
            &["night_light", "schedule"],
            Setting::Str(s.as_str().into()),
        )
    };
    rows.push(labeled(look, "When", None, Node::Space(0.0, 0.0)));
    rows.push(choices(
        look,
        7020,
        vec![
            (
                "Always".into(),
                nl.schedule == Schedule::Always,
                schedule(Schedule::Always),
            ),
            (
                "Set hours".into(),
                nl.schedule == Schedule::Times,
                schedule(Schedule::Times),
            ),
            (
                "Sunset to sunrise".into(),
                nl.schedule == Schedule::Sun,
                schedule(Schedule::Sun),
            ),
        ],
    ));
    let hours = match (nl.schedule, nl.location()) {
        (Schedule::Always, _) => return,
        (Schedule::Times, _) => true,
        (Schedule::Sun, Some((lat, lon))) => {
            rows.push(note(
                look,
                &format!("At latitude {lat:.2}, longitude {lon:.2}"),
            ));
            false
        }
        (Schedule::Sun, None) => {
            rows.push(note(
                look,
                "Set latitude and longitude under [night_light] in meowm.toml; \
                 until then, these hours are used",
            ));
            true
        }
    };
    if hours {
        rows.push(time_slider(look, 7030, "Starts", "start", nl.start));
        rows.push(time_slider(look, 7040, "Ends", "end", nl.end));
    }
    let fade = nl.transition.as_secs() / 60;
    rows.push(slider_row(
        look,
        7050,
        "Fade",
        Some("How long the change takes, at both ends of the night"),
        if fade == 0 {
            "At once".into()
        } else {
            minutes_label(fade)
        },
        fade as f32 / MAX_FADE_MINUTES as f32,
        |f| {
            // In steps of 5 minutes.
            let m = ((f * MAX_FADE_MINUTES as f32 / 5.0).round() * 5.0) as u64;
            let value = if m == 0 { "0".into() } else { format!("{m}m") };
            Msg::DragConfig(&["night_light", "transition"], Setting::Str(value))
        },
    ));
}

const MAX_FADE_MINUTES: u64 = 120;

/// A time of day on a slider, in steps of 15 minutes.
fn time_slider(
    look: &Look,
    key: u64,
    title: &str,
    field: &str,
    time: meowm_config::ClockTime,
) -> Node<Msg> {
    const DAY: f32 = 24.0 * 60.0;
    let keys: &'static [&'static str] = if field == "start" {
        &["night_light", "start"]
    } else {
        &["night_light", "end"]
    };
    slider_row(
        look,
        key,
        title,
        None,
        time.to_string(),
        f32::from(time.minutes) / (DAY - 15.0),
        move |f| {
            let m = ((f * (DAY - 15.0) / 15.0).round() * 15.0) as u16;
            let t = meowm_config::ClockTime::new(m / 60, m % 60);
            Msg::DragConfig(keys, Setting::Str(t.to_string()))
        },
    )
}

/// A title over a slider and the value it shows.
fn slider_row(
    look: &Look,
    key: u64,
    title: &str,
    subtitle: Option<&str>,
    shown: String,
    value: f32,
    on_change: impl Fn(f32) -> Msg + 'static,
) -> Node<Msg> {
    let slider = Node::Slider(Slider {
        value: value.clamp(0.0, 1.0),
        key,
        on_change: Rc::new(on_change),
        accent: look.accent,
        track: look.surface,
        min_width: 160.0,
    });
    // A fixed width, so the slider doesn't move as the value changes.
    let mut label = Button::new(Node::label(shown, look.style(look.fg, true)), key + 1);
    label.padding = (0.0, 0.0);
    label.min_width = 84.0;
    Node::column(
        vec![
            labeled(look, title, subtitle, Node::Space(0.0, 0.0)),
            Node::row(vec![slider, Node::button(label)], 12.0),
        ],
        6.0,
    )
}

/// "45 min", "1 h", "1 h 30 min".
fn minutes_label(m: u64) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}
