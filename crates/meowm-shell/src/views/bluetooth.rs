//! The Bluetooth module and panel: power, devices, pairing questions.

use meowm_config::{Config, shell::Shell};
use meowm_ui::{Align, Button, Field, Icon, Node, Stack, Toggle, icons};

use super::{Look, alpha, bar_button, nothing};
use crate::{
    model::{Model, Msg, PanelKind},
    services::bluetooth::{BtDevice, BtPrompt},
};

pub(super) fn bluetooth_module(model: &Model, _shell: &Shell, look: &Look, key: u64) -> Node<Msg> {
    let Some(bt) = model.bluetooth.as_ref().filter(|b| b.adapter.is_some()) else {
        return nothing();
    };
    let (icon, color) = match (bt.powered, bt.connected().next().is_some()) {
        (false, _) => (Icon::BluetoothOff, look.dim),
        (true, true) => (Icon::Bluetooth, look.fg),
        (true, false) => (Icon::Bluetooth, look.dim),
    };
    Node::button(bar_button(
        look,
        Node::icon(icon, look.bar_icon(), color),
        key,
        Msg::Panel(PanelKind::Bluetooth),
    ))
}

const PAD: f32 = 14.0;

fn button(look: &Look, text: &str, key: u64, on_click: Option<Msg>, primary: bool) -> Node<Msg> {
    let enabled = on_click.is_some();
    let color = match (primary, enabled) {
        (true, true) => look.panel,
        (_, false) => look.dim,
        (false, true) => look.fg,
    };
    let mut b = Button::new(Node::label(text, look.style(color, primary)), key);
    b.on_click = on_click;
    b.padding = (12.0, 6.0);
    b.background = Some(if primary && enabled {
        look.accent
    } else {
        look.surface
    });
    b.hover = enabled.then_some(if primary {
        alpha(look.panel, 0x30)
    } else {
        look.hover
    });
    b.radius = look.radius;
    Node::button(b)
}

fn prompt_view(model: &Model, look: &Look, prompt: &BtPrompt) -> Vec<Node<Msg>> {
    let title = |t: String| Node::shrinking(t, look.style(look.fg, true));
    let note = |t: String| Node::shrinking(t, look.style(look.dim, false));
    let actions = |no: &str, yes: &str, ok: Option<Msg>| {
        Node::row(
            vec![
                Node::Fill,
                button(look, no, 10, Some(Msg::CancelPrompt), false),
                button(look, yes, 11, ok, true),
            ],
            8.0,
        )
    };
    match prompt {
        BtPrompt::Confirm {
            device,
            passkey: Some(p),
            ..
        } => vec![
            title(format!("Pair with {device}?")),
            note("Check that it shows this code:".into()),
            Node::label(format!("{p:06}"), look.sized(1.6, look.fg, true)),
            actions("Cancel", "Pair", Some(Msg::BtAnswer(true))),
        ],
        BtPrompt::Confirm { device, .. } => vec![
            title(format!("Let {device} connect?")),
            actions("Deny", "Allow", Some(Msg::BtAnswer(true))),
        ],
        BtPrompt::Show { device, code } => vec![
            title(format!("Pairing with {device}")),
            note("Type this code on it, then press Enter there:".into()),
            Node::label(code.clone(), look.sized(1.6, look.fg, true)),
            Node::row(
                vec![
                    Node::Fill,
                    button(look, "Done", 10, Some(Msg::CancelPrompt), false),
                ],
                8.0,
            ),
        ],
        BtPrompt::Enter { device, .. } => vec![
            title(format!("Pairing with {device}")),
            note("Type the code it shows:".into()),
            Node::Field(Field {
                text: model.password.clone(),
                placeholder: "Code".into(),
                password: false,
                focused: true,
                key: 12,
                on_focus: Msg::FocusField,
                style: look.text,
                placeholder_color: look.dim,
                background: look.surface,
                accent: look.accent,
                radius: look.radius,
                min_width: 120.0,
            }),
            actions(
                "Cancel",
                "Pair",
                (!model.password.is_empty()).then_some(Msg::Submit),
            ),
        ],
    }
}

fn status(d: &BtDevice) -> &'static str {
    match (d.busy, d.connected, d.paired) {
        (true, true, _) => "Disconnecting…",
        (true, false, true) => "Connecting…",
        (true, false, false) => "Pairing…",
        (false, true, _) => "Connected",
        (false, false, true) => "Paired",
        (false, false, false) => "Click to pair",
    }
}

fn device_row(look: &Look, d: &BtDevice, key: u64) -> Node<Msg> {
    let color = if d.connected { look.accent } else { look.fg };
    let icon = if d.audio {
        Icon::Headphones
    } else {
        Icon::Bluetooth
    };
    let mut row = vec![
        Node::icon(icon, 18.0, color),
        Node::column(
            vec![
                Node::shrinking(d.name.clone(), look.style(look.fg, d.connected)),
                Node::shrinking(status(d), look.sized(0.88, look.dim, false)),
            ],
            1.0,
        ),
        Node::Fill,
    ];
    if let Some(level) = d.battery {
        row.push(Node::icon(
            icons::battery(f64::from(level), false),
            16.0,
            look.dim,
        ));
        row.push(Node::label(
            format!("{level}%"),
            look.style(look.dim, false),
        ));
    }
    let mut b = Button::new(Node::row(row, 10.0), key);
    if !d.busy {
        b.on_click = Some(if d.connected {
            Msg::BtDisconnect(d.path.clone())
        } else {
            Msg::BtConnect(d.path.clone())
        });
        // Right click: its options (forget, trust...).
        b.on_secondary = Some(Msg::BtMenu(Some(d.path.clone())));
        b.hover = Some(look.hover);
    }
    b.padding = (8.0, 6.0);
    b.radius = look.radius;
    b.align = Align::Start;
    Node::button(b)
}

/// A device's options, in place of the list.
fn device_menu(look: &Look, d: &BtDevice, asking: bool) -> Vec<Node<Msg>> {
    let mut back = Button::new(
        Node::row(
            vec![
                Node::label("‹", look.style(look.dim, true)),
                Node::column(
                    vec![
                        Node::shrinking(d.name.clone(), look.style(look.fg, true)),
                        Node::shrinking(
                            match &d.address {
                                Some(a) => format!("{} · {a}", status(d)),
                                None => status(d).to_owned(),
                            },
                            look.sized(0.88, look.dim, false),
                        ),
                    ],
                    1.0,
                ),
            ],
            8.0,
        ),
        300,
    );
    back.on_click = Some(Msg::BtMenu(None));
    back.on_secondary = Some(Msg::BtMenu(None));
    back.hover = Some(look.hover);
    back.padding = (8.0, 6.0);
    back.radius = look.radius;
    back.align = Align::Start;
    let mut rows = vec![Node::button(back)];

    if asking {
        rows.push(Node::shrinking(
            format!("Forget {}? It will have to pair again.", d.name),
            look.style(look.fg, false),
        ));
        rows.push(Node::row(
            vec![
                Node::Fill,
                button(look, "Cancel", 301, Some(Msg::BtForgetAsk(false)), false),
                button(
                    look,
                    "Forget",
                    302,
                    Some(Msg::BtForget(d.path.clone())),
                    true,
                ),
            ],
            8.0,
        ));
        return rows;
    }

    let entry = |text: &str, icon: Icon, key: u64, msg: Option<Msg>, color| {
        let mut b = Button::new(
            Node::row(
                vec![
                    Node::icon(icon, 16.0, color),
                    Node::shrinking(text.to_owned(), look.style(color, false)),
                ],
                10.0,
            ),
            key,
        );
        b.hover = msg.is_some().then_some(look.hover);
        b.on_click = msg;
        b.padding = (8.0, 6.0);
        b.radius = look.radius;
        b.align = Align::Start;
        Node::button(b)
    };
    let idle = !d.busy;
    rows.push(if d.connected {
        entry(
            "Disconnect",
            Icon::Bluetooth,
            303,
            idle.then(|| Msg::BtDisconnect(d.path.clone())),
            look.fg,
        )
    } else {
        entry(
            if d.paired {
                "Connect"
            } else {
                "Pair and connect"
            },
            Icon::Bluetooth,
            303,
            idle.then(|| Msg::BtConnect(d.path.clone())),
            look.fg,
        )
    });
    if d.paired {
        rows.push(Node::row(
            vec![
                Node::column(
                    vec![
                        Node::label("Trusted", look.style(look.fg, false)),
                        Node::shrinking(
                            "Lets it connect by itself",
                            look.sized(0.88, look.dim, false),
                        ),
                    ],
                    1.0,
                ),
                Node::Fill,
                Node::Toggle(Toggle {
                    on: d.trusted,
                    key: 304,
                    on_click: Msg::BtTrust(d.path.clone(), !d.trusted),
                    accent: look.accent,
                    off: look.surface,
                    knob: look.fg,
                }),
            ],
            10.0,
        ));
        rows.push(Node::Separator(look.surface));
        rows.push(entry(
            "Forget this device",
            Icon::Close,
            305,
            idle.then_some(Msg::BtForgetAsk(true)),
            look.danger,
        ));
    }
    rows
}

/// At most this many devices nobody paired.
const STRANGERS: usize = 8;

pub fn bluetooth_panel(model: &Model, _config: &Config, look: &Look) -> Node<Msg> {
    let Some(bt) = model.bluetooth.as_ref().filter(|b| b.adapter.is_some()) else {
        return Node::Column(
            Stack::new(
                vec![Node::label(
                    "No Bluetooth adapter",
                    look.style(look.dim, false),
                )],
                0.0,
            )
            .padding(PAD)
            .align(Align::Start),
        );
    };
    let mut rows = vec![Node::row(
        vec![
            Node::icon(
                if bt.powered {
                    Icon::Bluetooth
                } else {
                    Icon::BluetoothOff
                },
                18.0,
                look.fg,
            ),
            Node::label("Bluetooth", look.style(look.fg, true)),
            Node::Fill,
            Node::Toggle(Toggle {
                on: bt.powered,
                key: 1,
                on_click: Msg::BtPower(!bt.powered),
                accent: look.accent,
                off: look.surface,
                knob: look.fg,
            }),
        ],
        10.0,
    )];
    if let Some(p) = &model.bt_prompt {
        rows.push(Node::Separator(look.surface));
        rows.extend(prompt_view(model, look, p));
    }
    if bt.powered
        && let Some((path, asking)) = &model.bt_menu
        && let Some(d) = bt.devices.iter().find(|d| &d.path == path)
    {
        rows.push(Node::Separator(look.surface));
        rows.extend(device_menu(look, d, *asking));
    } else if bt.powered {
        let paired: Vec<&BtDevice> = bt.devices.iter().filter(|d| d.paired).collect();
        let others: Vec<&BtDevice> = bt
            .devices
            .iter()
            .filter(|d| !d.paired)
            .take(STRANGERS)
            .collect();
        if !paired.is_empty() {
            rows.push(Node::Separator(look.surface));
            for (i, d) in paired.into_iter().enumerate() {
                rows.push(device_row(look, d, 100 + i as u64));
            }
        }
        if !others.is_empty() {
            rows.push(Node::Separator(look.surface));
            rows.push(Node::label(
                "Other devices",
                look.sized(0.92, look.dim, true),
            ));
            for (i, d) in others.into_iter().enumerate() {
                rows.push(device_row(look, d, 200 + i as u64));
            }
        }
        if bt.discovering {
            rows.push(Node::label(
                "Looking for devices…",
                look.sized(0.88, look.dim, false),
            ));
        }
    }
    Node::Column(Stack::new(rows, 8.0).padding(PAD).align(Align::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{services::bluetooth::Bluetooth, views::tests::buttons};

    fn dev(name: &str, paired: bool, connected: bool) -> BtDevice {
        BtDevice {
            path: format!("/org/bluez/hci0/{name}"),
            name: name.into(),
            audio: true,
            paired,
            trusted: paired,
            connected,
            address: None,
            busy: false,
            battery: None,
            rssi: None,
        }
    }

    #[test]
    fn right_click_opens_options_and_forgetting_asks() {
        let config = Config::default();
        let look = Look::new(&config);
        let buds = "/org/bluez/hci0/buds".to_owned();
        let mut model = Model {
            bluetooth: Some(Bluetooth {
                adapter: Some("/org/bluez/hci0".into()),
                powered: true,
                discovering: false,
                devices: vec![dev("buds", true, true)],
            }),
            ..Model::default()
        };
        // The row's right click opens the menu, not forget.
        let row = device_row(&look, &model.bluetooth.as_ref().unwrap().devices[0], 1);
        let Node::Button(b) = row else { panic!() };
        assert_eq!(b.on_secondary, Some(Msg::BtMenu(Some(buds.clone()))));

        model.bt_menu = Some((buds.clone(), false));
        let b = buttons(&bluetooth_panel(&model, &config, &look));
        assert!(b.contains(&("Forget this device".into(), Some(Msg::BtForgetAsk(true)))));
        assert!(b.contains(&("Disconnect".into(), Some(Msg::BtDisconnect(buds.clone())))));
        assert!(
            !b.iter()
                .any(|(_, m)| *m == Some(Msg::BtForget(buds.clone())))
        );

        model.bt_menu = Some((buds.clone(), true));
        let b = buttons(&bluetooth_panel(&model, &config, &look));
        assert!(b.contains(&("Forget".into(), Some(Msg::BtForget(buds)))));
    }

    #[test]
    fn clicks_connect_or_disconnect() {
        let config = Config::default();
        let look = Look::new(&config);
        let model = Model {
            bluetooth: Some(Bluetooth {
                adapter: Some("/org/bluez/hci0".into()),
                powered: true,
                discovering: false,
                devices: vec![dev("buds", true, true), dev("speaker", false, false)],
            }),
            ..Model::default()
        };
        let b = buttons(&bluetooth_panel(&model, &config, &look));
        assert!(b.contains(&(
            "buds".into(),
            Some(Msg::BtDisconnect("/org/bluez/hci0/buds".into()))
        )));
        assert!(b.contains(&(
            "speaker".into(),
            Some(Msg::BtConnect("/org/bluez/hci0/speaker".into()))
        )));
    }
}
