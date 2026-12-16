//! The battery module and panel (with power profiles), and the power menu.

use meowm_config::{
    Config,
    shell::{PowerAction, Shell},
};
use meowm_ui::{Align, Button, Icon, Node, Stack, Toggle, icons};

use super::{Look, alpha, bar_button, nothing};
use crate::{
    model::{Model, Msg, PanelKind},
    services::power::{Battery, BatteryState},
};

/// The battery's color: warning and danger when low and discharging.
fn battery_color(b: &Battery, shell: &Shell, look: &Look) -> meowm_config::Color {
    if b.state.plugged() {
        look.fg
    } else if b.percent <= f64::from(shell.battery.critical) {
        look.danger
    } else if b.percent <= f64::from(shell.battery.low) {
        look.warning
    } else {
        look.fg
    }
}

pub(super) fn battery_module(model: &Model, shell: &Shell, look: &Look, key: u64) -> Node<Msg> {
    let Some(b) = &model.battery else {
        return nothing();
    };
    let color = battery_color(b, shell, look);
    let mut children = vec![Node::icon(
        icons::battery(b.percent, b.state == BatteryState::Charging),
        look.bar_icon(),
        color,
    )];
    if shell.battery.percent {
        children.push(Node::label(
            format!("{:.0}%", b.percent),
            look.style(color, false),
        ));
    }
    Node::button(bar_button(
        look,
        Node::row(children, 4.0),
        key,
        Msg::Panel(PanelKind::Battery),
    ))
}

/// "2 h 05 min", "12 min".
pub fn duration(secs: i64) -> String {
    let mins = (secs + 30) / 60;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

fn battery_status(b: &Battery) -> String {
    match (b.state, b.time_left) {
        (BatteryState::Charging, Some(t)) => format!("Charging, full in {}", duration(t)),
        (BatteryState::Charging, None) => "Charging".into(),
        (BatteryState::Discharging, Some(t)) => format!("{} left", duration(t)),
        (BatteryState::Discharging, None) => "On battery".into(),
        (BatteryState::Full, _) => "Fully charged".into(),
        (BatteryState::NotCharging, _) => "Plugged in, not charging".into(),
        (BatteryState::Unknown, _) => "Battery".into(),
    }
}

fn profile_look(name: &str) -> (Icon, String) {
    match name {
        "power-saver" => (Icon::Leaf, "Power saver".into()),
        "balanced" => (Icon::Balance, "Balanced".into()),
        crate::services::power::AUTO => (Icon::Balance, "Automatic".into()),
        "performance" => (Icon::Bolt, "Performance".into()),
        other => (Icon::Balance, other.into()),
    }
}

/// Padding inside panels, logical pixels.
const PAD: f32 = 14.0;

pub fn battery_panel(model: &Model, config: &Config, look: &Look) -> Node<Msg> {
    let shell = &config.shell;
    let mut rows = Vec::new();
    if let Some(b) = &model.battery {
        let color = battery_color(b, shell, look);
        rows.push(Node::row(
            vec![
                Node::icon(
                    icons::battery(b.percent, b.state == BatteryState::Charging),
                    40.0,
                    color,
                ),
                Node::column(
                    vec![
                        Node::label(format!("{:.0}%", b.percent), look.sized(1.6, color, true)),
                        Node::shrinking(battery_status(b), look.style(look.dim, false)),
                    ],
                    2.0,
                ),
            ],
            12.0,
        ));
    } else {
        rows.push(Node::label("No battery", look.style(look.dim, false)));
    }
    if let Some(p) = &model.profiles {
        rows.push(Node::Separator(look.surface));
        rows.push(Node::label("Power mode", look.style(look.dim, false)));
        let gap = 8.0;
        let n = p.available.len().max(1) as f32;
        let width = super::panel_width(PanelKind::Battery) as f32;
        let each = ((width - 2.0 * PAD - gap * (n - 1.0)) / n).floor();
        let buttons = p
            .available
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let active = *name == p.active;
                let (icon, label) = profile_look(name);
                let color = if active { look.accent } else { look.fg };
                let mut b = Button::new(
                    Node::Column(
                        Stack::new(
                            vec![
                                Node::icon(icon, 20.0, color),
                                Node::shrinking(label, look.sized(0.92, color, active)),
                            ],
                            4.0,
                        )
                        .align(Align::Center),
                    ),
                    i as u64 + 1,
                );
                b.on_click = (!active).then(|| Msg::SetProfile(name.clone()));
                b.padding = (4.0, 10.0);
                b.min_width = each;
                b.background = Some(if active {
                    alpha(look.accent, 0x30)
                } else {
                    look.surface
                });
                b.hover = (!active).then_some(look.hover);
                b.radius = look.radius;
                Node::button(b)
            })
            .collect();
        rows.push(Node::row(buttons, gap));
        if let Some(note) = &model.profile_note {
            rows.push(Node::shrinking(
                note.clone(),
                look.sized(0.88, look.warning, false),
            ));
        }
    }
    if let Some(c) = model.charge_limit {
        rows.push(Node::Separator(look.surface));
        let detail = match c.end {
            Some(end) => format!("Stops charging at {end}%"),
            None => "Doesn't charge to 100%".into(),
        };
        rows.push(Node::row(
            vec![
                Node::column(
                    vec![
                        Node::label("Battery conservation", look.style(look.fg, false)),
                        Node::shrinking(detail, look.sized(0.92, look.dim, false)),
                    ],
                    2.0,
                ),
                Node::Fill,
                Node::Toggle(Toggle {
                    on: c.on,
                    key: 100,
                    on_click: Msg::ChargeLimit(!c.on),
                    accent: look.accent,
                    off: look.surface,
                    knob: look.fg,
                }),
            ],
            8.0,
        ));
    }
    Node::Column(Stack::new(rows, 12.0).padding(PAD).align(Align::Start))
}

fn action_look(a: PowerAction) -> (Icon, &'static str) {
    match a {
        PowerAction::Lock => (Icon::Lock, "Lock"),
        PowerAction::Logout => (Icon::Logout, "Log out"),
        PowerAction::Suspend => (Icon::Suspend, "Suspend"),
        PowerAction::Hibernate => (Icon::Hibernate, "Hibernate"),
        PowerAction::Reboot => (Icon::Reboot, "Reboot"),
        PowerAction::Poweroff => (Icon::Power, "Power off"),
    }
}

/// Whether `a` asks first.
pub fn needs_confirm(a: PowerAction) -> bool {
    matches!(
        a,
        PowerAction::Logout | PowerAction::Reboot | PowerAction::Poweroff
    )
}

/// The entries the system allows, in the configured order.
pub fn power_actions(model: &Model, config: &Config) -> Vec<PowerAction> {
    config
        .shell
        .power
        .actions
        .iter()
        .copied()
        .filter(|a| match a {
            PowerAction::Suspend => model.power.suspend,
            PowerAction::Hibernate => model.power.hibernate,
            _ => true,
        })
        .collect()
}

pub fn power_panel(model: &Model, config: &Config, look: &Look) -> Node<Msg> {
    if let Some(a) = model.confirm {
        return confirm_view(a, look);
    }
    let rows = power_actions(model, config)
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            let (icon, label) = action_look(a);
            let mut b = Button::new(
                Node::row(
                    vec![
                        Node::icon(icon, 18.0, look.fg),
                        Node::label(label, look.style(look.fg, false)),
                    ],
                    12.0,
                ),
                i as u64 + 1,
            );
            b.on_click = Some(Msg::Power(a));
            b.padding = (10.0, 8.0);
            b.hover = Some(look.hover);
            b.radius = look.radius;
            b.align = Align::Start;
            Node::button(b)
        })
        .collect();
    Node::Column(Stack::new(rows, 2.0).padding(6.0).align(Align::Start))
}

fn confirm_view(a: PowerAction, look: &Look) -> Node<Msg> {
    let (icon, label) = action_look(a);
    let (question, detail) = match a {
        PowerAction::Logout => ("Log out?", "meowm quits, and every window closes."),
        PowerAction::Reboot => ("Reboot?", "Unsaved work may be lost."),
        _ => ("Power off?", "Unsaved work may be lost."),
    };
    let mut cancel = Button::new(Node::label("Cancel", look.style(look.fg, false)), 100);
    cancel.on_click = Some(Msg::Cancel);
    cancel.padding = (12.0, 6.0);
    cancel.background = Some(look.surface);
    cancel.hover = Some(look.hover);
    cancel.radius = look.radius;
    let mut ok = Button::new(Node::label(label, look.style(look.panel, true)), 101);
    ok.on_click = Some(Msg::Confirm);
    ok.padding = (12.0, 6.0);
    ok.background = Some(look.danger);
    ok.hover = Some(alpha(look.panel, 0x30));
    ok.radius = look.radius;
    Node::Column(
        Stack::new(
            vec![
                Node::row(
                    vec![
                        Node::icon(icon, 22.0, look.danger),
                        Node::label(question, look.sized(1.15, look.fg, true)),
                    ],
                    10.0,
                ),
                Node::shrinking(detail, look.style(look.dim, false)),
                Node::row(
                    vec![Node::Fill, Node::button(cancel), Node::button(ok)],
                    8.0,
                ),
            ],
            12.0,
        )
        .padding(PAD)
        .align(Align::Start),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{services::power::Capabilities, views::tests::buttons};

    #[test]
    fn durations_read_well() {
        assert_eq!(duration(59), "1 min");
        assert_eq!(duration(3600), "1 h");
        assert_eq!(duration(7500), "2 h 05 min");
    }

    #[test]
    fn power_menu_hides_what_the_system_cannot_do() {
        let config = Config::default();
        let look = Look::new(&config);
        let mut model = Model {
            power: Capabilities {
                suspend: true,
                hibernate: false,
            },
            ..Model::default()
        };
        let labels: Vec<String> = buttons(&power_panel(&model, &config, &look))
            .into_iter()
            .map(|b| b.0)
            .collect();
        assert_eq!(
            labels,
            ["Lock", "Log out", "Suspend", "Reboot", "Power off"]
        );

        model.confirm = Some(PowerAction::Poweroff);
        let b = buttons(&power_panel(&model, &config, &look));
        assert_eq!(
            b,
            [
                ("Cancel".into(), Some(Msg::Cancel)),
                ("Power off".into(), Some(Msg::Confirm))
            ]
        );
    }

    #[test]
    fn low_batteries_change_color() {
        let config = Config::default();
        let look = Look::new(&config);
        let b = |percent, state| Battery {
            percent,
            state,
            time_left: None,
        };
        let s = &config.shell;
        assert_eq!(
            battery_color(&b(50.0, BatteryState::Discharging), s, &look),
            look.fg
        );
        assert_eq!(
            battery_color(&b(15.0, BatteryState::Discharging), s, &look),
            look.warning
        );
        assert_eq!(
            battery_color(&b(5.0, BatteryState::Discharging), s, &look),
            look.danger
        );
        assert_eq!(
            battery_color(&b(5.0, BatteryState::Charging), s, &look),
            look.fg
        );
    }
}
