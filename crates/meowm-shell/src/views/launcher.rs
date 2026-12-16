//! The app launcher: a search field over the installed apps.

use meowm_config::Config;
use meowm_ui::{Align, Button, Field, Icon, Node, Stack};

use super::{Look, key};
use crate::model::{Model, Msg};

const ICON: f32 = 28.0;

pub fn launcher_view(model: &Model, config: &Config, look: &Look) -> Node<Msg> {
    let rows = config.shell.launcher.rows;
    let Some(state) = &model.launcher else {
        return Node::row(Vec::new(), 0.0);
    };
    let field = Node::Field(Field {
        text: state.query.clone(),
        placeholder: "Search apps".into(),
        password: false,
        focused: true,
        key: key(12, 0),
        on_focus: Msg::FocusField,
        style: look.sized(1.1, look.fg, false),
        placeholder_color: look.dim,
        background: look.surface,
        accent: look.accent,
        radius: look.radius,
        min_width: 120.0,
    });
    let search = Node::row(vec![Node::icon(Icon::Search, 18.0, look.dim), field], 10.0);
    let mut children = vec![search];
    let scroll = (
        Msg::LauncherScroll { down: false },
        Msg::LauncherScroll { down: true },
    );
    for (row, &i) in state
        .results
        .iter()
        .enumerate()
        .skip(state.offset)
        .take(rows)
    {
        let Some(app) = model.apps.get(i) else {
            continue;
        };
        let icon = match &app.icon {
            Some(image) => Node::image(image.clone(), ICON),
            None => Node::Space(ICON, ICON),
        };
        let detail = if app.generic.is_empty() {
            &app.comment
        } else {
            &app.generic
        };
        let mut text = vec![Node::shrinking(
            app.name.clone(),
            look.style(look.fg, false),
        )];
        if !detail.is_empty() {
            text.push(Node::shrinking(
                detail.clone(),
                look.sized(0.85, look.dim, false),
            ));
        }
        let mut b = Button::new(
            Node::row(vec![icon, Node::column(text, 1.0)], 10.0),
            key(12, 1 + row as u64),
        );
        b.on_click = Some(Msg::Launch(i));
        b.on_scroll = Some(scroll.clone());
        b.background = (row == state.selected).then_some(look.surface);
        b.hover = Some(look.hover);
        b.radius = look.radius;
        b.padding = (8.0, 5.0);
        b.align = Align::Start;
        children.push(Node::button(b));
    }
    if state.results.is_empty() {
        let text = if model.apps.is_empty() {
            "Looking for apps…"
        } else {
            "No apps match"
        };
        children.push(Node::Column(
            Stack::new(vec![Node::label(text, look.style(look.dim, false))], 0.0)
                .padding(12.0)
                .align(Align::Center),
        ));
    }
    Node::Column(Stack::new(children, 4.0).padding(10.0).align(Align::Start))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{model::LauncherState, services::apps::DesktopApp, views::tests::buttons};

    #[test]
    fn results_launch_the_app_they_show() {
        let app = |name: &str| DesktopApp {
            id: format!("{name}.desktop"),
            name: name.into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: vec![name.into()],
            terminal: false,
            path: None,
            icon: None,
            mime_types: Vec::new(),
            categories: Vec::new(),
        };
        let config = Config::default();
        let look = Look::new(&config);
        let model = Model {
            apps: Arc::new(vec![app("a"), app("b"), app("c")]),
            launcher: Some(LauncherState {
                query: "x".into(),
                results: vec![2, 0],
                ..LauncherState::default()
            }),
            ..Model::default()
        };
        let view = launcher_view(&model, &config, &look);
        let b = buttons(&view);
        assert_eq!(
            b,
            [
                ("c".into(), Some(Msg::Launch(2))),
                ("a".into(), Some(Msg::Launch(0)))
            ]
        );
    }
}
