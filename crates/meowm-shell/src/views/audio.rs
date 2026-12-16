//! The audio module and panel: speakers, microphones and each app.

use std::rc::Rc;

use meowm_config::{Config, shell::Shell};
use meowm_ui::{Align, Button, Icon, Node, Slider, Stack};

use super::{Look, bar_button, nothing};
use crate::{
    model::{Model, Msg, PanelKind},
    services::audio::{AudioCommand, Device},
};

/// The speaker icon for a volume.
pub fn speaker(volume: f32, muted: bool) -> Icon {
    let level = match volume {
        v if v <= 0.005 => 0,
        v if v < 0.34 => 1,
        v if v < 0.67 => 2,
        _ => 3,
    };
    Icon::Speaker { level, muted }
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

pub(super) fn audio_module(model: &Model, shell: &Shell, look: &Look, key: u64) -> Node<Msg> {
    let Some(sink) = model.audio.as_ref().and_then(|a| a.sink()) else {
        return nothing();
    };
    let color = if sink.muted { look.dim } else { look.fg };
    let mut children = vec![Node::icon(
        speaker(sink.volume, sink.muted),
        look.bar_icon(),
        color,
    )];
    if shell.audio.percent {
        children.push(Node::label(percent(sink.volume), look.style(color, false)));
    }
    let mut b = bar_button(
        look,
        Node::row(children, 4.0),
        key,
        Msg::Panel(PanelKind::Audio),
    );
    b.on_secondary = Some(Msg::Audio(AudioCommand::SinkMute(
        sink.name.clone(),
        !sink.muted,
    )));
    b.on_scroll = Some((Msg::VolumeStep { up: true }, Msg::VolumeStep { up: false }));
    Node::button(b)
}

/// Padding inside the panel, logical pixels.
const PAD: f32 = 14.0;

/// [mute button] [slider] [42%]
pub(super) fn volume_row(
    look: &Look,
    key: u64,
    icon: Icon,
    volume: f32,
    muted: bool,
    on_mute: Msg,
    on_change: Rc<dyn Fn(f32) -> Msg>,
) -> Node<Msg> {
    let mut mute = Button::new(
        Node::icon(icon, 18.0, if muted { look.dim } else { look.fg }),
        key,
    );
    mute.on_click = Some(on_mute);
    mute.padding = (5.0, 5.0);
    mute.hover = Some(look.hover);
    mute.radius = look.radius;
    let slider = Node::Slider(Slider {
        value: volume.min(1.0),
        key: key + 1,
        on_change,
        accent: if muted { look.dim } else { look.accent },
        track: look.surface,
        min_width: 100.0,
    });
    // A fixed width, so the slider doesn't move as the number changes.
    let mut label = Button::new(
        Node::label(
            percent(volume),
            look.style(if muted { look.dim } else { look.fg }, false),
        ),
        key + 2,
    );
    label.padding = (0.0, 0.0);
    label.min_width = 44.0;
    Node::row(vec![Node::button(mute), slider, Node::button(label)], 8.0)
}

/// Rows to pick the default device from, when there is a choice.
pub(super) fn device_list(
    look: &Look,
    key: u64,
    devices: &[Device],
    default: Option<&str>,
    pick: fn(String) -> AudioCommand,
) -> Vec<Node<Msg>> {
    if devices.len() < 2 {
        return Vec::new();
    }
    devices
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let chosen = default == Some(d.name.as_str());
            let mark = if chosen {
                Node::icon(Icon::Check, 16.0, look.accent)
            } else {
                Node::Space(16.0, 16.0)
            };
            let color = if chosen { look.fg } else { look.dim };
            let mut b = Button::new(
                Node::row(
                    vec![
                        mark,
                        Node::shrinking(d.description.clone(), look.style(color, false)),
                    ],
                    10.0,
                ),
                key + i as u64,
            );
            b.on_click = (!chosen).then(|| Msg::Audio(pick(d.name.clone())));
            b.padding = (8.0, 6.0);
            b.hover = (!chosen).then_some(look.hover);
            b.radius = look.radius;
            b.align = Align::Start;
            Node::button(b)
        })
        .collect()
}

pub(super) fn heading(look: &Look, text: &str) -> Node<Msg> {
    Node::label(text, look.sized(0.92, look.dim, true))
}

pub fn audio_panel(model: &Model, _config: &Config, look: &Look) -> Node<Msg> {
    let Some(audio) = &model.audio else {
        return Node::Column(
            Stack::new(
                vec![Node::label("No sound server", look.style(look.dim, false))],
                0.0,
            )
            .padding(PAD)
            .align(Align::Start),
        );
    };
    let mut rows = Vec::new();

    rows.push(heading(look, "Output"));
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
        rows.push(Node::label("No speakers", look.style(look.dim, false)));
    }
    rows.extend(device_list(
        look,
        100,
        &audio.sinks,
        audio.default_sink.as_deref(),
        AudioCommand::DefaultSink,
    ));

    if !audio.sources.is_empty() {
        rows.push(Node::Separator(look.surface));
        rows.push(heading(look, "Input"));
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

    if !audio.streams.is_empty() {
        rows.push(Node::Separator(look.surface));
        rows.push(heading(look, "Apps"));
        for (i, s) in audio.streams.iter().enumerate() {
            let index = s.index;
            let mut label = vec![Node::shrinking(s.app.clone(), look.style(look.fg, false))];
            if !s.title.is_empty() && s.title != s.app {
                label.push(Node::shrinking(
                    s.title.clone(),
                    look.style(look.dim, false),
                ));
            }
            rows.push(Node::Column(
                Stack::new(
                    vec![
                        Node::row(label, 8.0),
                        volume_row(
                            look,
                            1000 + 4 * i as u64,
                            speaker(s.volume, s.muted),
                            s.volume,
                            s.muted,
                            Msg::Audio(AudioCommand::StreamMute(index, !s.muted)),
                            Rc::new(move |v| Msg::Audio(AudioCommand::StreamVolume(index, v))),
                        ),
                    ],
                    2.0,
                )
                .align(Align::Start),
            ));
        }
    }
    Node::Column(Stack::new(rows, 10.0).padding(PAD).align(Align::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{services::audio::Audio, views::tests::buttons};

    fn device(name: &str) -> Device {
        Device {
            index: 0,
            name: name.into(),
            description: format!("{name} speakers"),
            volume: 0.5,
            muted: false,
        }
    }

    #[test]
    fn speaker_icon_follows_the_volume() {
        assert_eq!(
            speaker(0.0, false),
            Icon::Speaker {
                level: 0,
                muted: false
            }
        );
        assert_eq!(
            speaker(0.5, false),
            Icon::Speaker {
                level: 2,
                muted: false
            }
        );
        assert_eq!(
            speaker(1.2, true),
            Icon::Speaker {
                level: 3,
                muted: true
            }
        );
    }

    #[test]
    fn devices_are_listed_only_when_there_is_a_choice() {
        let config = Config::default();
        let look = Look::new(&config);
        let mut model = Model {
            audio: Some(Audio {
                sinks: vec![device("a")],
                default_sink: Some("a".into()),
                ..Audio::default()
            }),
            ..Model::default()
        };
        let picks = |m: &Model| {
            buttons(&audio_panel(m, &config, &look))
                .into_iter()
                .filter(|b| b.0.ends_with("speakers"))
                .map(|b| b.1)
                .collect::<Vec<_>>()
        };
        assert!(picks(&model).is_empty());
        model.audio.as_mut().unwrap().sinks.push(device("b"));
        assert_eq!(
            picks(&model),
            [
                None,
                Some(Msg::Audio(AudioCommand::DefaultSink("b".into())))
            ]
        );
    }
}
