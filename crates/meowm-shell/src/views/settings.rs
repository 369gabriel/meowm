//! The settings window's pages. Live things (sound, Bluetooth, power) act
//! at once; preferences are written into meowm.toml (`Msg::SetConfig`).

use std::{rc::Rc, time::Duration};

use meowm_config::{AccelProfile, Config, SwipeAxis};
use meowm_ipc::LayoutKind;
use meowm_ui::{Align, Button, Icon, Node, Stack, Toggle};

use super::{
    Look,
    audio::{device_list, speaker, volume_row},
    battery_panel, bluetooth_panel, layout_symbol, network_panel,
};
use crate::{
    config_edit::Setting,
    model::{Model, Msg, SettingsPage},
    services::audio::AudioCommand,
};

const PAD: f32 = 24.0;
/// Sidebar keys, apart from the pages'.
const SIDEBAR_KEYS: u64 = 1 << 40;

impl SettingsPage {
    pub const ALL: [Self; 6] = [
        Self::Sound,
        Self::Power,
        Self::Network,
        Self::Bluetooth,
        Self::Input,
        Self::Workspaces,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Sound => "Sound",
            Self::Power => "Power",
            Self::Network => "Network",
            Self::Bluetooth => "Bluetooth",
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

/// The chosen page.
pub fn settings_page(model: &Model, config: &Config, look: &Look) -> Node<Msg> {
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

/// The idle steps and the choices offered for each.
const IDLE_STEPS: [(&str, &[&str], &str); 4] = [
    ("Dim the screen", &["idle", "dim"], "dim"),
    ("Lock", &["idle", "lock"], "lock"),
    ("Turn the screen off", &["idle", "screen_off"], "screen_off"),
    ("Suspend", &["idle", "suspend"], "suspend"),
];
const IDLE_CHOICES: [(&str, Option<u64>); 7] = [
    ("Never", None),
    ("1 min", Some(60)),
    ("5 min", Some(300)),
    ("10 min", Some(600)),
    ("15 min", Some(900)),
    ("30 min", Some(1800)),
    ("1 h", Some(3600)),
];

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
    for (n, (title, keys, field)) in IDLE_STEPS.into_iter().enumerate() {
        let now = current(field).map(|d| d.as_secs());
        let mut options: Vec<(String, bool, Msg)> = IDLE_CHOICES
            .iter()
            .map(|(label, secs)| {
                let value = match secs {
                    None => Setting::Unset,
                    Some(s) if s % 3600 == 0 => Setting::Str(format!("{}h", s / 3600)),
                    Some(s) => Setting::Str(format!("{}m", s / 60)),
                };
                ((*label).to_owned(), now == *secs, set(keys, value))
            })
            .collect();
        // A time set by hand that isn't offered.
        if let Some(s) = now
            && !IDLE_CHOICES.iter().any(|(_, c)| *c == Some(s))
        {
            options.push((format!("{s} s"), true, Msg::FocusField));
        }
        rows.push(labeled(look, title, None, Node::Space(0.0, 0.0)));
        rows.push(choices(look, 5000 + n as u64 * 20, options));
    }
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
