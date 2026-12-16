//! The network module and panel: Wi-Fi networks, wired, and passwords.

use meowm_config::{Config, shell::Shell};
use meowm_ui::{Align, Button, Field, Icon, Node, Stack, Toggle};

use super::{Look, alpha, bar_button, nothing};
use crate::{
    model::{Model, Msg, PanelKind},
    services::network::{Primary, Security, Wifi},
};

/// Signal strength as icon bars.
pub fn bars(strength: u8) -> u8 {
    match strength {
        s if s > 75 => 4,
        s if s > 50 => 3,
        s if s > 25 => 2,
        s if s > 5 => 1,
        _ => 0,
    }
}

/// WPA passwords are 8 to 63 characters.
pub fn password_ok(password: &str) -> bool {
    (8..=63).contains(&password.chars().count())
}

pub(super) fn network_module(model: &Model, shell: &Shell, look: &Look, key: u64) -> Node<Msg> {
    let Some(net) = &model.network else {
        return nothing();
    };
    let wired =
        net.primary == Primary::Wired || (net.wired == Some(true) && net.active().is_none());
    let (icon, color, name) = if wired {
        (Icon::Ethernet, look.fg, String::new())
    } else if let Some(w) = net.active() {
        (
            Icon::Wifi {
                bars: bars(w.strength),
            },
            look.fg,
            w.ssid.clone(),
        )
    } else if let Some(w) = net.networks.iter().find(|n| n.connecting) {
        (Icon::Wifi { bars: 0 }, look.dim, w.ssid.clone())
    } else {
        (Icon::WifiOff, look.dim, String::new())
    };
    let mut children = vec![Node::icon(icon, look.bar_icon(), color)];
    if shell.network.ssid && !name.is_empty() {
        children.push(Node::shrinking(name, look.style(color, false)));
    }
    Node::button(bar_button(
        look,
        Node::row(children, 4.0),
        key,
        Msg::Panel(PanelKind::Network),
    ))
}

const PAD: f32 = 14.0;

fn small_button(
    look: &Look,
    text: &str,
    key: u64,
    on_click: Option<Msg>,
    primary: bool,
) -> Node<Msg> {
    let enabled = on_click.is_some();
    let color = match (primary, enabled) {
        (true, true) => look.panel,
        (_, false) => look.dim,
        (false, true) => look.fg,
    };
    let mut b = Button::new(Node::label(text, look.style(color, primary)), key);
    b.on_click = on_click;
    b.padding = (12.0, 6.0);
    b.background = Some(match (primary, enabled) {
        (true, true) => look.accent,
        _ => look.surface,
    });
    b.hover = enabled.then_some(if primary {
        alpha(look.panel, 0x30)
    } else {
        look.hover
    });
    b.radius = look.radius;
    Node::button(b)
}

/// A password field with Cancel and Connect under it.
fn password_view(model: &Model, look: &Look, key: u64) -> Node<Msg> {
    let field = Node::Field(Field {
        text: model.password.clone(),
        placeholder: "Password".into(),
        password: true,
        focused: true,
        key,
        on_focus: Msg::FocusField,
        style: look.text,
        placeholder_color: look.dim,
        background: look.surface,
        accent: look.accent,
        radius: look.radius,
        min_width: 120.0,
    });
    let ok = password_ok(&model.password).then_some(Msg::Submit);
    Node::Column(
        Stack::new(
            vec![
                field,
                Node::row(
                    vec![
                        Node::Fill,
                        small_button(look, "Cancel", key + 1, Some(Msg::CancelPrompt), false),
                        small_button(look, "Connect", key + 2, ok, true),
                    ],
                    8.0,
                ),
            ],
            8.0,
        )
        .align(Align::Start),
    )
}

fn status(w: &Wifi) -> Option<&'static str> {
    if w.active {
        Some("Connected")
    } else if w.connecting {
        Some("Connecting…")
    } else if w.security == Security::Enterprise {
        Some("Needs setting up with nmcli")
    } else if w.known.is_some() {
        Some("Saved")
    } else {
        None
    }
}

fn network_row(look: &Look, w: &Wifi, key: u64) -> Node<Msg> {
    let color = if w.active { look.accent } else { look.fg };
    let mut text = vec![Node::shrinking(
        w.ssid.clone(),
        look.style(look.fg, w.active),
    )];
    if let Some(s) = status(w) {
        text.push(Node::shrinking(s, look.sized(0.88, look.dim, false)));
    }
    let mut row = vec![
        Node::icon(
            Icon::Wifi {
                bars: bars(w.strength),
            },
            18.0,
            color,
        ),
        Node::column(text, 1.0),
        Node::Fill,
    ];
    if w.security != Security::Open {
        row.push(Node::icon(Icon::Padlock, 14.0, look.dim));
    }
    if w.active {
        row.push(small_button(
            look,
            "Disconnect",
            key + 1,
            Some(Msg::Disconnect),
            false,
        ));
    }
    let mut b = Button::new(Node::row(row, 10.0), key);
    let joinable = !w.active && !w.connecting && w.security != Security::Enterprise;
    b.on_click = joinable.then(|| Msg::Join(w.ssid.clone()));
    b.padding = (8.0, 6.0);
    b.hover = joinable.then_some(look.hover);
    b.radius = look.radius;
    b.align = Align::Start;
    Node::button(b)
}

/// At most this many networks.
const SHOWN: usize = 12;

pub fn network_panel(model: &Model, _config: &Config, look: &Look) -> Node<Msg> {
    let Some(net) = &model.network else {
        return Node::Column(
            Stack::new(
                vec![Node::label(
                    "No NetworkManager",
                    look.style(look.dim, false),
                )],
                0.0,
            )
            .padding(PAD)
            .align(Align::Start),
        );
    };
    let mut rows = Vec::new();
    if net.wifi_device.is_some() {
        let on = net.wifi_enabled && net.wifi_hardware;
        rows.push(Node::row(
            vec![
                Node::icon(
                    if on {
                        Icon::Wifi { bars: 4 }
                    } else {
                        Icon::WifiOff
                    },
                    18.0,
                    look.fg,
                ),
                Node::label("Wi-Fi", look.style(look.fg, true)),
                Node::Fill,
                Node::Toggle(Toggle {
                    on: net.wifi_enabled,
                    key: 1,
                    on_click: Msg::Wifi(!net.wifi_enabled),
                    accent: look.accent,
                    off: look.surface,
                    knob: look.fg,
                }),
            ],
            10.0,
        ));
        if !net.wifi_hardware {
            rows.push(Node::shrinking(
                "Turned off by a switch on the computer",
                look.style(look.dim, false),
            ));
        }
    }
    if let Some(p) = &model.prompt {
        rows.push(Node::Separator(look.surface));
        rows.push(Node::shrinking(
            format!("Password for {}", p.ssid),
            look.style(look.fg, true),
        ));
        if p.retry {
            rows.push(Node::shrinking(
                "That password didn't work.",
                look.style(look.warning, false),
            ));
        }
        rows.push(password_view(model, look, 10));
    }
    if let Some(up) = net.wired {
        rows.push(Node::Separator(look.surface));
        rows.push(Node::row(
            vec![
                Node::icon(Icon::Ethernet, 18.0, look.fg),
                Node::label("Wired", look.style(look.fg, false)),
                Node::Fill,
                Node::label(
                    if up { "Connected" } else { "Unplugged" },
                    look.style(look.dim, false),
                ),
            ],
            10.0,
        ));
    }
    if net.wifi_enabled && net.wifi_device.is_some() && model.prompt.is_none() {
        rows.push(Node::Separator(look.surface));
        if net.networks.is_empty() {
            rows.push(Node::label(
                "Looking for networks…",
                look.style(look.dim, false),
            ));
        }
        // The one being typed for stays put, under the one in use, while
        // the others move with their signal.
        let asking = model.asking.as_deref();
        let mut shown: Vec<&Wifi> = net.networks.iter().take(SHOWN).collect();
        if let Some(pos) = shown.iter().position(|w| Some(w.ssid.as_str()) == asking) {
            let w = shown.remove(pos);
            let at = shown
                .iter()
                .take_while(|w| w.active || w.connecting)
                .count();
            shown.insert(at, w);
        }
        for (i, w) in shown.into_iter().enumerate() {
            let key = 100 + 4 * i as u64;
            rows.push(network_row(look, w, key));
            if model.asking.as_deref() == Some(w.ssid.as_str()) {
                rows.push(password_view(model, look, key + 2));
            }
        }
    }
    Node::Column(Stack::new(rows, 8.0).padding(PAD).align(Align::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{services::network::Network, views::tests::buttons};

    fn wifi(ssid: &str, security: Security, known: bool, active: bool) -> Wifi {
        Wifi {
            ssid: ssid.into(),
            raw_ssid: ssid.as_bytes().to_vec(),
            strength: 60,
            security,
            ap: format!("/ap/{ssid}"),
            known: known.then(|| format!("/c/{ssid}")),
            active,
            connecting: false,
        }
    }

    #[test]
    fn passwords_need_eight_characters() {
        assert!(!password_ok("short"));
        assert!(password_ok("long enough"));
    }

    #[test]
    fn rows_join_and_the_active_one_disconnects() {
        let config = Config::default();
        let look = Look::new(&config);
        let mut model = Model {
            network: Some(Network {
                wifi_enabled: true,
                wifi_hardware: true,
                wifi_device: Some("/dev/wlan".into()),
                networks: vec![
                    wifi("home", Security::Psk, true, true),
                    wifi("cafe", Security::Open, false, false),
                ],
                ..Network::default()
            }),
            ..Model::default()
        };
        let b = buttons(&network_panel(&model, &config, &look));
        assert!(b.contains(&("home".into(), None)));
        assert!(b.contains(&("Disconnect".into(), Some(Msg::Disconnect))));
        assert!(b.contains(&("cafe".into(), Some(Msg::Join("cafe".into())))));

        // Asking for a password: Connect waits for a valid one.
        model.asking = Some("cafe".into());
        model.password = "abc".into();
        let b = buttons(&network_panel(&model, &config, &look));
        assert!(b.contains(&("Connect".into(), None)));
        model.password = "abcdefgh".into();
        let b = buttons(&network_panel(&model, &config, &look));
        assert!(b.contains(&("Connect".into(), Some(Msg::Submit))));
    }
}
