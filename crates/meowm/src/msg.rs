//! `meowm msg`: talks to the running compositor over IPC.

use std::{fmt::Write as _, str::FromStr};

use anyhow::{Context, bail};
use clap::Subcommand;
use meowm_ipc::{
    Action, EventKind, OutputChange, OutputInfo, Reply, Request, ShareSource, WindowInfo,
    WorkspaceInfo, client::Connection,
};

#[derive(Subcommand)]
pub enum MsgCommand {
    Version,
    /// List monitors, on and off.
    Outputs,
    /// Change a monitor until the config is reloaded:
    /// `output DP-2 mode 1920x1080@144`, `output eDP-1 off`,
    /// `output DP-2 position 1920,0`, `output eDP-1 scale 1.25`,
    /// `output DP-2 transform 90`, `output DP-2 vrr on`.
    /// `output dump` prints the current layout as config.
    Output {
        #[arg(required = true, num_args = 1.., allow_hyphen_values = true)]
        args: Vec<String>,
    },
    Workspaces,
    Windows,
    FocusedWindow,
    /// Run an action as a keybinding would: `action focus left`,
    /// `action spawn kitty`.
    Action {
        #[arg(required = true, num_args = 1.., trailing_var_arg = true, allow_hyphen_values = true)]
        action: Vec<String>,
    },
    /// Print events as JSON lines as they happen: workspaces, windows,
    /// focus, outputs (default: all).
    Subscribe {
        kinds: Vec<String>,
    },
    /// Ask the user to click a monitor or a window, and print it (exits
    /// with 1 when cancelled). This is xdg-desktop-portal-wlr's chooser for
    /// screen sharing: given its list on stdin ("Monitor: <name> ...",
    /// "Window: <title> (<id>)"), it offers what's listed and prints the
    /// line picked. Without a list it prints a monitor's name or
    /// "Window: <id>".
    PickOutput,
}

pub fn run(cmd: MsgCommand, json: bool) -> anyhow::Result<()> {
    let mut conn = Connection::connect().context("cannot reach meowm")?;
    let (request, dump) = match cmd {
        MsgCommand::Version => (Request::Version, false),
        MsgCommand::Outputs => (Request::Outputs, false),
        MsgCommand::Workspaces => (Request::Workspaces, false),
        MsgCommand::Windows => (Request::Windows, false),
        MsgCommand::FocusedWindow => (Request::FocusedWindow, false),
        MsgCommand::Action { action } => {
            let text = if action.len() == 1 {
                action[0].clone()
            } else {
                action
                    .iter()
                    .map(|a| quote(a))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let action = Action::from_str(&text).map_err(|e| anyhow::anyhow!("{e}"))?;
            (Request::Action(action), false)
        }
        MsgCommand::Output { args } => {
            if args.len() == 1 && args[0] == "dump" {
                (Request::Outputs, true)
            } else {
                let (name, change) = output_change(&args)?;
                (
                    Request::Output {
                        output: name,
                        change,
                    },
                    false,
                )
            }
        }
        MsgCommand::PickOutput => return pick_output(&mut conn),
        MsgCommand::Subscribe { kinds } => {
            let kinds = if kinds.is_empty() {
                EventKind::ALL.to_vec()
            } else {
                kinds
                    .iter()
                    .map(|k| {
                        EventKind::parse(k).with_context(|| {
                            format!("unknown event kind {k}: workspaces, windows, focus, outputs")
                        })
                    })
                    .collect::<anyhow::Result<_>>()?
            };
            if let Err(err) = conn.send(&Request::Subscribe(kinds))? {
                bail!("{err}");
            }
            loop {
                print!("{}", conn.next_line()?);
            }
        }
    };

    let reply = match conn.send(&request)? {
        Ok(reply) => reply,
        Err(err) => bail!("{err}"),
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&reply)?);
        return Ok(());
    }
    match reply {
        Reply::Ok => {}
        Reply::Version(v) => println!("meowm {v}"),
        Reply::Outputs(outputs) if dump => print!("{}", dump_outputs(&outputs)),
        Reply::Outputs(outputs) => print!("{}", format_outputs(&outputs)),
        Reply::Workspaces(ws) => print!("{}", format_workspaces(&ws)),
        Reply::Windows(windows) => {
            for w in &windows {
                println!("{}", format_window(w));
            }
        }
        Reply::FocusedWindow(Some(w)) => println!("{}", format_window(&w)),
        Reply::FocusedWindow(None) => println!("no window is focused"),
        Reply::Picked(name) => println!("{}", name.unwrap_or_default()),
        Reply::PickedSource(source) => {
            println!("{}", source.map(|s| bare_line(&s)).unwrap_or_default())
        }
    }
    Ok(())
}

/// `msg pick-output`.
fn pick_output(conn: &mut Connection) -> anyhow::Result<()> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    let offered: Vec<String> = if stdin.is_terminal() {
        Vec::new()
    } else {
        stdin.lock().lines().map_while(Result::ok).collect()
    };
    // Without a list (xdg-desktop-portal-wlr's "simple" chooser, or a
    // terminal) anything goes.
    let (monitors, windows) = if offered.is_empty() {
        (true, true)
    } else {
        (
            offered.iter().any(|l| l.starts_with("Monitor: ")),
            offered.iter().any(|l| l.starts_with("Window: ")),
        )
    };
    let source = if windows {
        match conn.send(&Request::PickSource { monitors, windows })? {
            Ok(Reply::PickedSource(Some(source))) => source,
            Ok(Reply::PickedSource(None)) => bail!("cancelled"),
            Ok(other) => bail!("unexpected reply: {other:?}"),
            Err(err) => bail!("{err}"),
        }
    } else if monitors {
        // The request a meowm from before window sharing knows too.
        match conn.send(&Request::PickOutput)? {
            Ok(Reply::Picked(Some(name))) => ShareSource::Monitor(name),
            Ok(Reply::Picked(None)) => bail!("cancelled"),
            Ok(other) => bail!("unexpected reply: {other:?}"),
            Err(err) => bail!("{err}"),
        }
    } else {
        bail!("nothing to pick from");
    };
    if offered.is_empty() {
        println!("{}", bare_line(&source));
        return Ok(());
    }
    match offered_line(&offered, &source) {
        Some(line) => println!("{line}"),
        None => bail!("{} wasn't offered", bare_line(&source)),
    }
    Ok(())
}

/// What the chooser prints without a list: the monitor's name, or
/// "Window: <identifier>".
fn bare_line(source: &ShareSource) -> String {
    match source {
        ShareSource::Monitor(name) => name.clone(),
        ShareSource::Window { identifier, .. } => format!("Window: {identifier}"),
    }
}

/// The chooser line for `source`: "Monitor: <name>" or "Monitor: <name>
/// <description>" for a monitor, "Window: <title> (<identifier>)" for a
/// window.
fn offered_line<'a>(offered: &'a [String], source: &ShareSource) -> Option<&'a str> {
    offered
        .iter()
        .map(String::as_str)
        .find(|line| match source {
            ShareSource::Monitor(name) => line.strip_prefix("Monitor: ").is_some_and(|rest| {
                rest == name
                    || rest
                        .strip_prefix(name.as_str())
                        .is_some_and(|r| r.starts_with(' '))
            }),
            ShareSource::Window { identifier, .. } => {
                line.starts_with("Window: ") && line.ends_with(&format!(" ({identifier})"))
            }
        })
}

/// Quotes an argument for the action parser if it needs it.
fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && !arg.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
    {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn output_change(args: &[String]) -> anyhow::Result<(String, OutputChange)> {
    let usage = "expected `output <name> on|off|mode M|position X,Y|scale S|transform T|vrr V|\
                 mirror <other>|mirror off`";
    let [name, what, rest @ ..] = args else {
        bail!("{usage}");
    };
    let value = || {
        rest.first()
            .cloned()
            .with_context(|| format!("{what} needs a value"))
    };
    let change = match what.as_str() {
        "on" | "enable" => OutputChange::On,
        "off" | "disable" => OutputChange::Off,
        "mode" => OutputChange::Mode(value()?),
        "position" | "pos" => {
            let (x, y) = match rest {
                [xy] => xy.split_once([',', ' ']).context("position is X,Y")?,
                [x, y] => (x.as_str(), y.as_str()),
                _ => bail!("position is X,Y"),
            };
            OutputChange::Position {
                x: x.trim().parse().context("position is X,Y")?,
                y: y.trim().parse().context("position is X,Y")?,
            }
        }
        "scale" => OutputChange::Scale(value()?.parse().context("scale is a number")?),
        "transform" => OutputChange::Transform(value()?),
        "vrr" | "adaptive-sync" => OutputChange::Vrr(value()?),
        "mirror" => match value()?.as_str() {
            "off" | "none" => OutputChange::Mirror(None),
            source => OutputChange::Mirror(Some(source.to_owned())),
        },
        _ => bail!("{usage}"),
    };
    Ok((name.clone(), change))
}

fn refresh(mhz: u32) -> String {
    if mhz.is_multiple_of(1000) {
        format!("{}", mhz / 1000)
    } else {
        let s = format!("{:.3}", f64::from(mhz) / 1000.0);
        s.trim_end_matches('0').to_owned()
    }
}

fn format_outputs(outputs: &[OutputInfo]) -> String {
    let mut s = String::new();
    for o in outputs {
        let _ = writeln!(s, "{} \"{}\"", o.name, o.description);
        match &o.current {
            Some(c) => {
                let mode = c
                    .mode
                    .and_then(|i| o.modes.get(i))
                    .map(|m| format!("{}x{} @ {} Hz", m.width, m.height, refresh(m.refresh_mhz)))
                    .unwrap_or_else(|| "unknown mode".into());
                let _ = writeln!(
                    s,
                    "  {mode}, at {},{} ({}x{} logical), scale {}, transform {}, vrr {}",
                    c.x,
                    c.y,
                    c.width,
                    c.height,
                    c.scale,
                    c.transform,
                    if c.vrr { "on" } else { "off" }
                );
            }
            None => s.push_str("  off\n"),
        }
        if o.physical_size.0 > 0 {
            let _ = writeln!(s, "  {}x{} mm", o.physical_size.0, o.physical_size.1);
        }
        let modes: Vec<String> = o
            .modes
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let current = o.current.as_ref().is_some_and(|c| c.mode == Some(i));
                format!(
                    "{}x{}@{}{}{}",
                    m.width,
                    m.height,
                    refresh(m.refresh_mhz),
                    if m.preferred { "+" } else { "" },
                    if current { "*" } else { "" }
                )
            })
            .collect();
        let _ = writeln!(s, "  modes: {}", modes.join(" "));
    }
    s
}

/// The outputs as config: paste into meowm.toml to keep this layout.
fn dump_outputs(outputs: &[OutputInfo]) -> String {
    let mut s = String::from("# The current monitor layout (meowm msg output dump).\n");
    for o in outputs {
        let name = if o.description.is_empty() || o.description == o.name {
            o.name.clone()
        } else {
            o.description.clone()
        };
        let _ = writeln!(s, "\n[[output]]\nname = {name:?}  # {}", o.name);
        let Some(c) = &o.current else {
            s.push_str("enabled = false\n");
            continue;
        };
        if let Some(m) = c.mode.and_then(|i| o.modes.get(i)) {
            let _ = writeln!(
                s,
                "mode = \"{}x{}@{}\"",
                m.width,
                m.height,
                refresh(m.refresh_mhz)
            );
        }
        let _ = writeln!(s, "position = [{}, {}]", c.x, c.y);
        let _ = writeln!(s, "scale = {:?}", c.scale);
        if c.transform != "normal" {
            let _ = writeln!(s, "transform = {:?}", c.transform);
        }
        if c.vrr {
            s.push_str("vrr = \"on\"\n");
        }
    }
    s
}

fn format_workspaces(workspaces: &[WorkspaceInfo]) -> String {
    let mut s = String::new();
    let mut last_output = None;
    for ws in workspaces {
        if last_output != Some(&ws.output) {
            let _ = writeln!(s, "{}", ws.output);
            last_output = Some(&ws.output);
        }
        if ws.windows == 0 && !ws.active {
            continue;
        }
        let _ = writeln!(
            s,
            "  {}{} {} ({} window{})",
            ws.id,
            if ws.focused {
                " (focused)"
            } else if ws.active {
                " (shown)"
            } else {
                ""
            },
            ws.layout,
            ws.windows,
            if ws.windows == 1 { "" } else { "s" }
        );
    }
    s
}

fn format_window(w: &WindowInfo) -> String {
    let mut flags = Vec::new();
    if w.focused {
        flags.push("focused");
    }
    if w.floating {
        flags.push("floating");
    }
    if w.fullscreen {
        flags.push("fullscreen");
    }
    format!(
        "#{} {} {:?} on {} workspace {}, {}x{} at {},{}{}",
        w.id,
        w.app_id.as_deref().unwrap_or("-"),
        w.title.as_deref().unwrap_or(""),
        w.output,
        w.workspace,
        w.width,
        w.height,
        w.x,
        w.y,
        if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_portals_line() {
        let offered = vec![
            "Monitor: DP-1 LG Electronics LG ULTRAGEAR".to_owned(),
            "Monitor: DP-10 Philips".to_owned(),
            "Window: kitty (abc)".to_owned(),
            "Window: notes (draft) (abcd)".to_owned(),
        ];
        let monitor = |name: &str| ShareSource::Monitor(name.to_owned());
        let window = |id: &str| ShareSource::Window {
            identifier: id.to_owned(),
            title: String::new(),
        };
        assert_eq!(
            offered_line(&offered, &monitor("DP-1")),
            Some(offered[0].as_str())
        );
        assert_eq!(
            offered_line(&offered, &monitor("DP-10")),
            Some(offered[1].as_str())
        );
        assert_eq!(offered_line(&offered, &monitor("DP-2")), None);
        assert_eq!(
            offered_line(&["Monitor: eDP-1".to_owned()], &monitor("eDP-1")),
            Some("Monitor: eDP-1")
        );
        assert_eq!(
            offered_line(&offered, &window("abc")),
            Some(offered[2].as_str())
        );
        // A title with parentheses in it.
        assert_eq!(
            offered_line(&offered, &window("abcd")),
            Some(offered[3].as_str())
        );
        assert_eq!(offered_line(&offered, &window("draft")), None);
    }

    #[test]
    fn prints_without_a_list() {
        assert_eq!(bare_line(&ShareSource::Monitor("DP-1".into())), "DP-1");
        let window = ShareSource::Window {
            identifier: "abc".into(),
            title: "kitty".into(),
        };
        assert_eq!(bare_line(&window), "Window: abc");
    }

    #[test]
    fn refresh_rates_print_like_the_config_writes_them() {
        assert_eq!(refresh(60_000), "60");
        assert_eq!(refresh(179_961), "179.961");
        assert_eq!(refresh(59_950), "59.95");
    }

    #[test]
    fn output_changes_parse() {
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(
            output_change(&args("DP-2 position 1920,0")).unwrap(),
            ("DP-2".into(), OutputChange::Position { x: 1920, y: 0 })
        );
        assert_eq!(
            output_change(&args("DP-2 position -1920 0")).unwrap().1,
            OutputChange::Position { x: -1920, y: 0 }
        );
        assert_eq!(
            output_change(&args("eDP-1 off")).unwrap().1,
            OutputChange::Off
        );
        assert_eq!(
            output_change(&args("eDP-1 scale 1.25")).unwrap().1,
            OutputChange::Scale(1.25)
        );
        assert!(output_change(&args("eDP-1 scale")).is_err());
        assert!(output_change(&args("eDP-1 sideways")).is_err());
    }

    #[test]
    fn arguments_with_spaces_are_quoted() {
        assert_eq!(quote("kitty"), "kitty");
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote("say \"hi\""), "\"say \\\"hi\\\"\"");
    }
}
