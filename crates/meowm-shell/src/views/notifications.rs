//! Notifications: the bell in the bar, the popups and the center.

use std::time::SystemTime;

use meowm_config::{Color, Config, shell::Shell};
use meowm_ui::{Align, Button, Icon, Node, Rect, Scene, Stack, Toggle};

use super::{Look, alpha, bar_button, key};
use crate::{
    clock,
    model::{Model, Msg, PanelKind},
    services::notifications::{Notification, Urgency},
};

/// Logical width of the center.
pub const CENTER_WIDTH: u32 = 380;
/// Notifications the center shows at once.
const CENTER_ROWS: usize = 5;
const PAD: f32 = 12.0;
const ICON: f32 = 36.0;
/// The popups' key space: a card is `id << 4`, its buttons the keys after.
const POPUPS: u64 = 10;

/// The bell: crossed out with do-not-disturb, with the unread count.
pub fn notifications_module(model: &Model, look: &Look, k: u64) -> Node<Msg> {
    let dnd = model.do_not_disturb;
    let color = if dnd { look.dim } else { look.fg };
    let mut children = vec![Node::icon(Icon::Bell { off: dnd }, look.bar_icon(), color)];
    let unread = model.unread();
    if unread > 0 {
        children.push(Node::label(
            unread.min(99).to_string(),
            look.style(look.accent, true),
        ));
    }
    let mut b = bar_button(
        look,
        Node::row(children, 3.0),
        k,
        Msg::Panel(PanelKind::Notifications),
    );
    b.on_secondary = Some(Msg::DoNotDisturb(!dnd));
    Node::button(b)
}

/// "now", "5 min", "14:32", or "Mon 14:32" past a day.
pub fn age(time: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(time).map_or(0, |d| d.as_secs());
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => clock::format_at("%H:%M", Some(time)),
        _ => clock::format_at("%a %H:%M", Some(time)),
    }
}

/// One notification, `width` logical pixels wide.
#[allow(clippy::too_many_arguments)]
pub fn card(
    look: &Look,
    n: &Notification,
    width: f32,
    body_lines: usize,
    background: Color,
    k: u64,
    scroll: Option<(Msg, Msg)>,
    now: SystemTime,
) -> Node<Msg> {
    let text_w = width - 2.0 * PAD - if n.icon.is_some() { ICON + 10.0 } else { 0.0 };
    let small = look.sized(0.85, look.dim, false);
    let mut close = Button::new(Node::icon(Icon::Close, 11.0, look.dim), k + 1);
    close.on_click = Some(Msg::NoteDismiss(n.id));
    close.padding = (5.0, 5.0);
    close.hover = Some(look.hover);
    close.radius = look.radius;
    let header = Node::row(
        vec![
            Node::shrinking(n.app.clone(), small),
            Node::Fill,
            Node::label(age(n.time, now), small),
            Node::button(close),
        ],
        6.0,
    );
    let summary_color = if n.urgency == Urgency::Critical {
        look.danger
    } else {
        look.fg
    };
    let mut text = vec![
        header,
        Node::paragraph(
            n.summary.clone(),
            look.style(summary_color, true),
            text_w,
            2,
        ),
    ];
    if !n.body.is_empty() && body_lines > 0 {
        text.push(Node::paragraph(
            n.body.clone(),
            look.style(alpha(look.fg, 0xcc), false),
            text_w,
            body_lines,
        ));
    }
    let text = Node::column(text, 2.0);
    let top = match &n.icon {
        Some(image) => Node::Row(
            Stack::new(vec![Node::image(image.clone(), ICON), text], 10.0).align(Align::Start),
        ),
        None => text,
    };
    let mut rows = vec![top];
    if !n.actions.is_empty() {
        let buttons = n
            .actions
            .iter()
            .take(3)
            .enumerate()
            .map(|(i, (action, label))| {
                let mut b = Button::new(
                    Node::shrinking(label.clone(), look.style(look.fg, false)),
                    k + 2 + i as u64,
                );
                b.on_click = Some(Msg::NoteAction {
                    id: n.id,
                    action: action.clone(),
                });
                b.background = Some(look.surface);
                b.hover = Some(look.hover);
                b.radius = look.radius;
                b.padding = (10.0, 5.0);
                Node::button(b)
            })
            .collect();
        rows.push(Node::row(buttons, 6.0));
    }
    let mut b = Button::new(
        Node::Column(Stack::new(rows, 8.0).padding(PAD).align(Align::Start)),
        k,
    );
    b.on_click = Some(Msg::NoteClick(n.id));
    b.on_scroll = scroll;
    b.background = Some(background);
    b.padding = (0.0, 0.0);
    b.radius = look.radius * 1.5;
    b.align = Align::Start;
    if n.urgency == Urgency::Critical {
        // A thin danger-colored edge; only the edge, so a see-through
        // card stays see-through.
        b.border = Some(look.danger);
    }
    Node::button(b)
}

/// The popups, newest nearest the screen's edge.
pub fn popups_view(model: &Model, config: &Config, look: &Look, newest_first: bool) -> Node<Msg> {
    let shell = &config.shell;
    let now = SystemTime::now();
    let mut cards: Vec<Node<Msg>> = model
        .notes
        .iter()
        .filter(|n| n.popup)
        .take(shell.notifications.max_visible)
        .map(|note| {
            card(
                look,
                &note.n,
                shell.notifications.width as f32,
                shell.notifications.body_lines,
                look.panel,
                key(POPUPS, u64::from(note.n.id) << 4),
                None,
                now,
            )
        })
        .collect();
    if !newest_first {
        cards.reverse();
    }
    Node::Column(Stack::new(cards, 8.0).align(Align::Start))
}

/// Where the cards are in the laid out popups: what meowm blurs behind,
/// leaving the gaps between them clear.
pub fn card_rects(scene: &Scene<Msg>) -> Vec<Rect> {
    scene
        .regions
        .iter()
        .filter(|r| r.key >> 32 == POPUPS && r.key & 0xf == 0)
        .map(|r| r.rect)
        .collect()
}

/// The notification center.
pub fn center_panel(model: &Model, _shell: &Shell, look: &Look) -> Node<Msg> {
    let dnd = model.do_not_disturb;
    let header = Node::row(
        vec![
            Node::label("Notifications", look.style(look.fg, true)),
            Node::Fill,
            Node::label("Do not disturb", look.style(look.dim, false)),
            Node::Toggle(Toggle {
                on: dnd,
                key: key(11, 0),
                on_click: Msg::DoNotDisturb(!dnd),
                accent: look.accent,
                off: look.surface,
                knob: look.fg,
            }),
        ],
        8.0,
    );
    let mut rows = vec![header];
    let now = SystemTime::now();
    if model.notes.is_empty() {
        rows.push(Node::Column(
            Stack::new(
                vec![
                    Node::icon(Icon::Bell { off: dnd }, 28.0, look.dim),
                    Node::label("No notifications", look.style(look.dim, false)),
                ],
                8.0,
            )
            .padding(20.0)
            .align(Align::Center),
        ));
    } else {
        let total = model.notes.len();
        let offset = model.center_offset.min(total.saturating_sub(1));
        if offset > 0 {
            rows.push(more(look, &format!("{offset} newer")));
        }
        let scroll = Some((
            Msg::CenterScroll { down: false },
            Msg::CenterScroll { down: true },
        ));
        for note in model.notes.iter().skip(offset).take(CENTER_ROWS) {
            rows.push(card(
                look,
                &note.n,
                CENTER_WIDTH as f32 - 2.0 * PAD,
                3,
                look.surface,
                key(11, u64::from(note.n.id) << 4),
                scroll.clone(),
                now,
            ));
        }
        let below = total.saturating_sub(offset + CENTER_ROWS);
        if below > 0 {
            rows.push(more(look, &format!("{below} older")));
        }
        let mut clear = Button::new(
            Node::label("Clear all", look.style(look.fg, false)),
            key(11, 1),
        );
        clear.on_click = Some(Msg::ClearNotes);
        clear.background = Some(look.surface);
        clear.hover = Some(look.hover);
        clear.radius = look.radius;
        clear.padding = (10.0, 5.0);
        let count = if total == 1 {
            "1 notification".to_owned()
        } else {
            format!("{total} notifications")
        };
        rows.push(Node::row(
            vec![
                Node::label(count, look.sized(0.85, look.dim, false)),
                Node::Fill,
                Node::button(clear),
            ],
            8.0,
        ));
    }
    Node::Column(Stack::new(rows, 8.0).padding(PAD).align(Align::Start))
}

fn more(look: &Look, text: &str) -> Node<Msg> {
    Node::Column(
        Stack::new(
            vec![Node::label(text, look.sized(0.85, look.dim, false))],
            0.0,
        )
        .align(Align::Center),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{model::Note, views::tests::buttons};

    fn note(id: u32, actions: &[(&str, &str)]) -> Note {
        Note {
            n: Notification {
                id,
                app: "app".into(),
                summary: format!("summary {id}"),
                body: "body".into(),
                icon: None,
                actions: actions
                    .iter()
                    .map(|(k, l)| ((*k).into(), (*l).into()))
                    .collect(),
                default_action: false,
                urgency: Urgency::Normal,
                expire_timeout: -1,
                transient: false,
                resident: false,
                time: SystemTime::now(),
            },
            popup: true,
            deadline: None,
            seen: false,
        }
    }

    #[test]
    fn ages_read_naturally() {
        let now = SystemTime::now();
        assert_eq!(age(now, now), "now");
        assert_eq!(age(now - Duration::from_secs(300), now), "5 min");
    }

    #[test]
    fn popups_show_actions_and_respect_the_limit() {
        let mut config = Config::default();
        config.shell.notifications.max_visible = 2;
        let look = Look::new(&config);
        let model = Model {
            notes: vec![note(3, &[("reply", "Reply")]), note(2, &[]), note(1, &[])],
            ..Model::default()
        };
        let view = popups_view(&model, &config, &look, true);
        let b = buttons(&view);
        assert!(b.contains(&(
            "Reply".into(),
            Some(Msg::NoteAction {
                id: 3,
                action: "reply".into()
            })
        )));
        let Node::Column(s) = &view else {
            panic!("a column");
        };
        assert_eq!(s.children.len(), 2);
    }

    /// Every character is 8 pixels wide, lines 16 high.
    struct Mono;

    impl meowm_ui::Fonts for Mono {
        fn width(&mut self, text: &str, _: meowm_ui::TextStyle) -> f32 {
            8.0 * text.chars().count() as f32
        }
        fn line_height(&mut self, _: meowm_ui::TextStyle) -> f32 {
            16.0
        }
        fn ellipsize(&mut self, text: &str, _: meowm_ui::TextStyle, _: f32) -> String {
            text.into()
        }
    }

    #[test]
    fn blur_goes_behind_each_card_not_the_gaps() {
        let config = Config::default();
        let look = Look::new(&config);
        let mut critical = note(2, &[]);
        critical.n.urgency = Urgency::Critical;
        let model = Model {
            notes: vec![note(3, &[("reply", "Reply")]), critical, note(1, &[])],
            ..Model::default()
        };
        let view = popups_view(&model, &config, &look, true);
        let width = config.shell.notifications.width as f32;
        let scene = meowm_ui::layout_panel(&mut Mono, &view, width, 4000.0, 1.0, None);
        let rects = card_rects(&scene);
        assert_eq!(rects.len(), 3, "one per card, not their buttons");
        for pair in rects.windows(2) {
            let gap = pair[1].y - (pair[0].y + pair[0].h);
            assert!((gap - 8.0).abs() < 0.5, "the 8 px gap stays clear: {gap}");
        }
        assert!(rects.iter().all(|r| (r.w - width).abs() < 0.5));
    }

    #[test]
    fn the_center_lists_and_clears() {
        let config = Config::default();
        let look = Look::new(&config);
        let empty = center_panel(&Model::default(), &config.shell, &look);
        assert!(!buttons(&empty).iter().any(|b| b.0 == "Clear all"));
        let model = Model {
            notes: (1..=8).rev().map(|i| note(i, &[])).collect(),
            ..Model::default()
        };
        let view = center_panel(&model, &config.shell, &look);
        assert!(buttons(&view).contains(&("Clear all".into(), Some(Msg::ClearNotes))));
    }
}
