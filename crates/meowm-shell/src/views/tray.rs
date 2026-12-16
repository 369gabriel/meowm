//! The tray: apps' icons in the bar, and their menus in a panel.

use meowm_config::{Config, shell::Shell};
use meowm_ui::{Align, Button, Icon, Node, Stack};

use super::{Look, bar_button, key, nothing};
use crate::{
    model::{Model, Msg},
    services::tray::{MenuItem, Status},
};

pub(super) fn tray_module(model: &Model, shell: &Shell, look: &Look) -> Node<Msg> {
    let buttons: Vec<Node<Msg>> = model
        .tray
        .iter()
        .filter(|i| shell.tray.passive || i.status != Status::Passive)
        .enumerate()
        .map(|(n, item)| {
            let child = match &item.icon {
                Some(icon) => Node::image(icon.clone(), look.bar_icon()),
                // No picture: its first letter.
                None => Node::label(
                    item.title
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                    look.style(look.dim, true),
                ),
            };
            let click = if item.menu_on_click() {
                Msg::TrayMenu(item.key.clone())
            } else {
                Msg::TrayClick(item.key.clone())
            };
            let mut b = bar_button(look, child, key(8, n as u64), click);
            b.on_secondary = Some(match item.menu {
                Some(_) => Msg::TrayMenu(item.key.clone()),
                None => Msg::TrayClick(item.key.clone()),
            });
            b.on_scroll = Some((
                Msg::TrayScroll {
                    key: item.key.clone(),
                    up: true,
                },
                Msg::TrayScroll {
                    key: item.key.clone(),
                    up: false,
                },
            ));
            b.indicator = (item.status == Status::NeedsAttention).then_some(look.warning);
            Node::button(b)
        })
        .collect();
    if buttons.is_empty() {
        return nothing();
    }
    Node::row(buttons, 0.0)
}

/// The entries shown: the menu, or the submenu opened in it.
fn shown<'a>(root: &'a MenuItem, path: &[i32]) -> (&'a MenuItem, Option<&'a MenuItem>) {
    let (mut level, mut parent) = (root, None);
    for id in path {
        match level.children.iter().find(|c| c.id == *id) {
            Some(c) => {
                parent = Some(level);
                level = c;
            }
            None => break,
        }
    }
    (level, parent)
}

pub fn tray_panel(model: &Model, _config: &Config, look: &Look) -> Node<Msg> {
    let note = |t: &str| {
        Node::Column(
            Stack::new(vec![Node::label(t, look.style(look.dim, false))], 0.0)
                .padding(14.0)
                .align(Align::Start),
        )
    };
    let Some(open) = &model.tray_menu else {
        return note("Nothing to show");
    };
    let Some(root) = &open.menu else {
        return note(if open.loaded {
            "This menu can't be read"
        } else {
            "Loading…"
        });
    };
    let (level, _) = shown(root, &open.path);
    let mut rows = Vec::new();
    if !open.path.is_empty() {
        let mut back = Button::new(
            Node::row(
                vec![
                    Node::label("‹", look.style(look.dim, true)),
                    Node::shrinking(level.label.clone(), look.style(look.fg, true)),
                ],
                8.0,
            ),
            1,
        );
        back.on_click = Some(Msg::TrayMenuBack);
        back.hover = Some(look.hover);
        back.padding = (10.0, 6.0);
        back.radius = look.radius;
        back.align = Align::Start;
        rows.push(Node::button(back));
        rows.push(Node::Separator(look.surface));
    }
    // Labels line up when some entries have a checkmark.
    let marks = level.children.iter().any(|c| c.toggle.is_some());
    for (n, entry) in level.children.iter().enumerate() {
        if entry.separator {
            rows.push(Node::Separator(look.surface));
            continue;
        }
        let color = if entry.enabled { look.fg } else { look.dim };
        let mark = match entry.toggle {
            Some((_, true)) => Node::icon(Icon::Check, 14.0, look.accent),
            _ if marks => Node::Space(14.0, 14.0),
            _ => Node::Space(0.0, 0.0),
        };
        let mut row = vec![
            mark,
            Node::shrinking(entry.label.clone(), look.style(color, false)),
        ];
        if !entry.children.is_empty() {
            row.push(Node::Fill);
            row.push(Node::icon(Icon::ChevronRight, 12.0, look.dim));
        }
        let mut b = Button::new(Node::row(row, 8.0), 100 + n as u64);
        if entry.enabled {
            b.on_click = Some(Msg::TrayMenuEntry(entry.id));
            b.hover = Some(look.hover);
        }
        b.padding = (10.0, 6.0);
        b.radius = look.radius;
        b.align = Align::Start;
        rows.push(Node::button(b));
    }
    if rows.is_empty() {
        return note("This menu is empty");
    }
    Node::Column(Stack::new(rows, 2.0).padding(6.0).align(Align::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::TrayMenuState, views::tests::buttons};

    fn entry(id: i32, label: &str, children: Vec<MenuItem>) -> MenuItem {
        MenuItem {
            id,
            label: label.into(),
            enabled: true,
            separator: false,
            toggle: None,
            children,
        }
    }

    #[test]
    fn submenus_open_in_place() {
        let config = Config::default();
        let look = Look::new(&config);
        let root = entry(
            0,
            "",
            vec![
                entry(1, "Open", vec![]),
                entry(2, "More", vec![entry(3, "Deep", vec![])]),
            ],
        );
        let mut model = Model {
            tray_menu: Some(TrayMenuState {
                key: "k".into(),
                menu: Some(root),
                loaded: true,
                path: vec![],
            }),
            ..Model::default()
        };
        let b = buttons(&tray_panel(&model, &config, &look));
        assert!(b.contains(&("Open".into(), Some(Msg::TrayMenuEntry(1)))));
        assert!(b.contains(&("More".into(), Some(Msg::TrayMenuEntry(2)))));
        model.tray_menu.as_mut().unwrap().path = vec![2];
        let b = buttons(&tray_panel(&model, &config, &look));
        assert!(b.contains(&("Deep".into(), Some(Msg::TrayMenuEntry(3)))));
        assert!(b.iter().any(|(_, m)| *m == Some(Msg::TrayMenuBack)));
    }
}
