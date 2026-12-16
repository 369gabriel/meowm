//! Reading monitors from DRM: names, identity and modes.
//!
//! Used by the udev backend, and by `meowm outputs`, which opens the GPUs
//! read-only to list monitors without taking over the display.

use std::{
    fs::File,
    os::fd::{AsFd, BorrowedFd},
    path::Path,
};

use meowm_config::ModeInfo;
use smithay::reexports::drm::{
    self,
    control::{Device as ControlDevice, ModeTypeFlags, connector},
};

use crate::output::format_description;

/// What a connector tells about the monitor behind it.
#[derive(Debug, Clone)]
pub struct Monitor {
    /// `eDP-1`, `DP-2`, `HDMI-A-1`.
    pub connector: String,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    /// "make model serial", if the monitor reported any of them.
    pub description: Option<String>,
    /// Physical size in millimeters (0 if unknown).
    pub size_mm: (u32, u32),
    /// The laptop's own panel.
    pub internal: bool,
}

impl Monitor {
    pub fn read(device: &impl ControlDevice, info: &connector::Info) -> Self {
        let edid = edid_info(device, info.handle());
        let make = edid.as_ref().and_then(|e| e.make());
        let model = edid.as_ref().and_then(|e| e.model());
        let serial = edid.as_ref().and_then(|e| e.serial());
        Self {
            connector: connector_name(info),
            description: format_description(make.as_deref(), model.as_deref(), serial.as_deref()),
            make,
            model,
            serial,
            size_mm: info.size().unwrap_or((0, 0)),
            internal: matches!(
                info.interface(),
                connector::Interface::EmbeddedDisplayPort
                    | connector::Interface::LVDS
                    | connector::Interface::DSI
            ),
        }
    }
}

/// `eDP-1`, `DP-2`, `HDMI-A-1`: the names the kernel and other compositors use.
pub fn connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// The connector's modes in the form mode picking works with.
pub fn mode_infos(info: &connector::Info) -> Vec<ModeInfo> {
    info.modes()
        .iter()
        .map(|m| {
            let (w, h) = m.size();
            ModeInfo {
                width: w,
                height: h,
                refresh: refresh_mhz(m),
                preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
            }
        })
        .collect()
}

/// A mode's refresh rate in millihertz, computed from its timings (the
/// `vrefresh` field is rounded to whole hertz).
pub fn refresh_mhz(mode: &drm::control::Mode) -> u32 {
    let clock = u64::from(mode.clock()) * 1000; // kHz → Hz
    let (htotal, vtotal) = (u64::from(mode.hsync().2), u64::from(mode.vsync().2));
    if htotal == 0 || vtotal == 0 {
        return mode.vrefresh() * 1000;
    }
    let mut refresh = clock * 1000 * 1000 / (htotal * vtotal);
    let flags = mode.flags();
    use drm::control::ModeFlags;
    if flags.contains(ModeFlags::INTERLACE) {
        refresh *= 2;
    }
    if flags.contains(ModeFlags::DBLSCAN) {
        refresh /= 2;
    }
    if mode.vscan() > 1 {
        refresh /= u64::from(mode.vscan());
    }
    // Round to the millihertz from the extra precision.
    u32::try_from((refresh + 500) / 1000).unwrap_or(u32::MAX)
}

/// The monitor's EDID, parsed.
fn edid_info(
    device: &impl ControlDevice,
    conn: connector::Handle,
) -> Option<libdisplay_info::info::Info> {
    let props = device.get_properties(conn).ok()?;
    let (info, value) = props
        .into_iter()
        .filter_map(|(handle, value)| Some((device.get_property(handle).ok()?, value)))
        .find(|(info, _)| info.name().to_str() == Ok("EDID"))?;
    let blob = info.value_type().convert_value(value).as_blob()?;
    let data = device.get_property_blob(blob).ok()?;
    libdisplay_info::info::Info::parse_edid(&data).ok()
}

/// A GPU opened read-only, for listing monitors.
struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

/// `meowm outputs`: prints every connected monitor with the names the
/// config accepts, its modes and size.
pub fn print_outputs() -> anyhow::Result<()> {
    let mut cards: Vec<_> = std::fs::read_dir("/dev/dri")?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("card"))
        })
        .collect();
    cards.sort();
    if cards.is_empty() {
        anyhow::bail!("no GPUs found in /dev/dri");
    }
    let mut found = false;
    for path in cards {
        found |= print_card(&path)?;
    }
    if !found {
        println!("No monitors connected.");
    }
    Ok(())
}

fn print_card(path: &Path) -> anyhow::Result<bool> {
    let card = match File::open(path) {
        Ok(f) => Card(f),
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return Ok(false);
        }
    };
    let Ok(resources) = card.resource_handles() else {
        // Not a display device (render-only GPU).
        return Ok(false);
    };
    let mut found = false;
    for &handle in resources.connectors() {
        let Ok(info) = card.get_connector(handle, true) else {
            continue;
        };
        if info.state() != connector::State::Connected {
            continue;
        }
        found = true;
        let mon = Monitor::read(&card, &info);
        println!(
            "{}{}",
            mon.connector,
            if mon.internal { " (built-in)" } else { "" }
        );
        match &mon.description {
            Some(d) => println!("  name: \"{d}\""),
            None => println!("  name: (the monitor reports none; use the connector)"),
        }
        if mon.size_mm != (0, 0) {
            let (w, h) = mon.size_mm;
            let inches = (f64::from(w).hypot(f64::from(h)) / 25.4 * 10.0).round() / 10.0;
            println!("  size: {w}×{h} mm ({inches}\")");
        }
        println!("  modes:");
        let mut modes = mode_infos(&info);
        modes.sort_by_key(|m| {
            (
                std::cmp::Reverse(u32::from(m.width) * u32::from(m.height)),
                std::cmp::Reverse(m.refresh),
            )
        });
        modes.dedup();
        for m in modes {
            println!(
                "    {}x{}@{:.3}{}",
                m.width,
                m.height,
                f64::from(m.refresh) / 1000.0,
                if m.preferred { " (preferred)" } else { "" }
            );
        }
    }
    Ok(found)
}
