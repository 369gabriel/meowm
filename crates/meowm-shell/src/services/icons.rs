//! Icons for the tray: looked up by name in freedesktop icon themes (or an
//! app's own folder), loaded from PNG or SVG files, or taken from the raw
//! ARGB pixels apps send.

use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
};

use meowm_config::Color;
use meowm_ui::Image;
use tiny_skia::Pixmap;
use tracing::debug;

/// SVGs are drawn this big; pictures are shrunk when drawn.
const SIZE: u32 = 64;
/// The size looked for in themes, in pixels.
const WANTED: u32 = 48;

pub struct IconLoader {
    /// Folders holding themes, best first.
    bases: Vec<PathBuf>,
    /// The theme and the themes it inherits, then hicolor; each with its
    /// folders (relative), best size first.
    themes: Vec<(String, Vec<String>)>,
    /// Symbolic icons are drawn in this color.
    fg: Color,
    cache: HashMap<(String, Option<String>), Option<Image>>,
}

impl IconLoader {
    /// `theme`: empty means GTK's setting, or a common theme.
    pub fn new(theme: &str, fg: Color) -> Self {
        let bases = bases();
        let first = if theme.is_empty() {
            gtk_theme()
                .or_else(|| {
                    ["Adwaita", "breeze", "Papirus"]
                        .into_iter()
                        .find(|t| bases.iter().any(|b| b.join(t).join("index.theme").exists()))
                        .map(String::from)
                })
                .unwrap_or_else(|| "hicolor".into())
        } else {
            theme.to_owned()
        };
        let mut names = vec![first];
        let mut i = 0;
        while i < names.len() && names.len() < 16 {
            if let Some(index) = read_index(&bases, &names[i]) {
                for parent in index.inherits {
                    if !names.contains(&parent) {
                        names.push(parent);
                    }
                }
            }
            i += 1;
        }
        if !names.iter().any(|n| n == "hicolor") {
            names.push("hicolor".into());
        }
        let themes: Vec<(String, Vec<String>)> = names
            .into_iter()
            .map(|name| {
                let dirs = read_index(&bases, &name)
                    .map(|i| i.dirs)
                    .unwrap_or_default();
                (name, dirs)
            })
            .collect();
        debug!(
            "icon themes: {}",
            themes
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Self {
            bases,
            themes,
            fg,
            cache: HashMap::new(),
        }
    }

    /// The icon called `name` (or at that path), looking in the app's
    /// folder `extra` first.
    pub fn named(&mut self, name: &str, extra: Option<&str>) -> Option<Image> {
        if name.is_empty() {
            return None;
        }
        let key = (name.to_owned(), extra.map(String::from));
        if let Some(found) = self.cache.get(&key) {
            return found.clone();
        }
        let image = self.find(name, extra).and_then(|path| {
            let image = load(&path);
            if image.is_none() {
                debug!("cannot load the icon {}", path.display());
            }
            image
        });
        let symbolic = format!("{name}-symbolic");
        let (image, name) = match image {
            // Themes like Adwaita now ship most icons as symbolic only.
            None if !name.ends_with("-symbolic") && !name.contains('/') => (
                self.find(&symbolic, extra).and_then(|p| load(&p)),
                symbolic.as_str(),
            ),
            found => (found, name),
        };
        let image = match image {
            Some(i) if name.ends_with("-symbolic") => Some(recolor(&i, self.fg).unwrap_or(i)),
            other => other,
        };
        if image.is_none() {
            debug!("no icon called {name}");
        }
        self.cache.insert(key, image.clone());
        image
    }

    fn find(&self, name: &str, extra: Option<&str>) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Some(PathBuf::from(name));
        }
        if let Some(dir) = extra.filter(|d| !d.is_empty())
            && let Some(found) = search(Path::new(dir), name, 4)
        {
            return Some(found);
        }
        for (theme, dirs) in &self.themes {
            for dir in dirs {
                for base in &self.bases {
                    let folder = base.join(theme).join(dir);
                    for ext in ["svg", "png"] {
                        let path = folder.join(format!("{name}.{ext}"));
                        if path.is_file() {
                            return Some(path);
                        }
                    }
                }
            }
        }
        // Old-style icons, outside themes.
        data_dirs().into_iter().find_map(|d| {
            ["svg", "png"]
                .into_iter()
                .map(|ext| d.join("pixmaps").join(format!("{name}.{ext}")))
                .find(|p| p.is_file())
        })
    }
}

/// An icon from the ARGB32 (big-endian) pictures an app sends, one of
/// them: the smallest that is still big enough, or the biggest.
pub fn from_argb(pictures: &[(i32, i32, Vec<u8>)]) -> Option<Image> {
    let ok = |(w, h, data): &&(i32, i32, Vec<u8>)| {
        *w > 0 && *h > 0 && data.len() == (*w as usize) * (*h as usize) * 4
    };
    let best = pictures
        .iter()
        .filter(ok)
        .filter(|(w, _, _)| *w as u32 >= WANTED)
        .min_by_key(|(w, _, _)| *w)
        .or_else(|| pictures.iter().filter(ok).max_by_key(|(w, _, _)| *w))?;
    let (w, h, data) = best;
    let mut rgba = Vec::with_capacity(data.len());
    for px in data.as_chunks::<4>().0 {
        let (a, r, g, b) = (px[0], px[1], px[2], px[3]);
        rgba.extend_from_slice(&[mul(r, a), mul(g, a), mul(b, a), a]);
    }
    Image::from_rgba(*w as u32, *h as u32, rgba)
}

fn mul(c: u8, a: u8) -> u8 {
    ((u16::from(c) * u16::from(a) + 127) / 255) as u8
}

/// Loads a PNG or SVG file.
fn load(path: &Path) -> Option<Image> {
    let data = fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg") {
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let scale = SIZE as f32 / size.width().max(size.height());
        let (w, h) = (
            (size.width() * scale).ceil() as u32,
            (size.height() * scale).ceil() as u32,
        );
        let mut pixmap = Pixmap::new(w.max(1), h.max(1))?;
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        return Some(Image::new(pixmap));
    }
    let picture = image::load_from_memory(&data).ok()?.to_rgba8();
    let (w, h) = picture.dimensions();
    let mut rgba = picture.into_raw();
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        px[0] = mul(px[0], a);
        px[1] = mul(px[1], a);
        px[2] = mul(px[2], a);
    }
    Image::from_rgba(w, h, rgba)
}

/// The same shape in `color` (symbolic icons are drawn dark gray, for light
/// backgrounds).
fn recolor(image: &Image, color: Color) -> Option<Image> {
    let mut pixmap = Pixmap::new(image.width(), image.height())?;
    image.draw(
        &mut pixmap,
        meowm_ui::Rect {
            x: 0.0,
            y: 0.0,
            w: image.width() as f32,
            h: image.height() as f32,
        },
    );
    for px in pixmap.data_mut().as_chunks_mut::<4>().0 {
        let a = px[3];
        px[0] = mul(color.r, a);
        px[1] = mul(color.g, a);
        px[2] = mul(color.b, a);
    }
    Some(Image::new(pixmap))
}

/// Looks for `name`.svg or .png under `dir`, a few levels deep: an SVG, or
/// the biggest PNG.
fn search(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let mut found = Vec::new();
    collect(dir, name, depth, &mut found);
    if let Some(svg) = found
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "svg"))
    {
        return Some(svg.clone());
    }
    found
        .into_iter()
        .max_by_key(|p| image::image_dimensions(p).map(|(w, _)| w).unwrap_or(0))
}

fn collect(dir: &Path, name: &str, depth: u32, out: &mut Vec<PathBuf>) {
    for ext in ["svg", "png"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            out.push(path);
        }
    }
    if depth == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                collect(&e.path(), name, depth - 1, out);
            }
        }
    }
}

pub fn data_dirs() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut dirs = vec![
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share")),
    ];
    let system = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        system
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    );
    dirs
}

/// Where themes live: ~/.icons, then each data folder's icons.
fn bases() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut bases = vec![home.join(".icons")];
    for d in data_dirs() {
        let icons = d.join("icons");
        if icons.is_dir() && !bases.contains(&icons) {
            bases.push(icons);
        }
    }
    bases
}

/// `gtk-icon-theme-name` from GTK's settings.
fn gtk_theme() -> Option<String> {
    let home = env::var_os("HOME").map(PathBuf::from)?;
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    ["gtk-4.0", "gtk-3.0"].into_iter().find_map(|v| {
        let text = fs::read_to_string(config.join(v).join("settings.ini")).ok()?;
        text.lines().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "gtk-icon-theme-name").then(|| v.trim().trim_matches('"').to_owned())
        })
    })
}

#[derive(Debug, Default, PartialEq)]
struct Index {
    inherits: Vec<String>,
    /// Folders, best first.
    dirs: Vec<String>,
}

fn read_index(bases: &[PathBuf], theme: &str) -> Option<Index> {
    bases.iter().find_map(|b| {
        let text = fs::read_to_string(b.join(theme).join("index.theme")).ok()?;
        Some(parse_index(&text))
    })
}

/// Reads a theme's index.theme: what it inherits, and its folders ranked:
/// scalable ones, then fixed sizes from the wanted size up, then smaller.
fn parse_index(text: &str) -> Index {
    let mut index = Index::default();
    let mut section = String::new();
    let mut dirs: Vec<String> = Vec::new();
    // Per folder: size, scale, scalable.
    let mut info: HashMap<String, (u32, u32, bool)> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let list = || {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        if section == "Icon Theme" {
            match k {
                "Inherits" => index.inherits = list().collect(),
                "Directories" | "ScaledDirectories" => dirs.extend(list()),
                _ => {}
            }
        } else {
            let e = info.entry(section.clone()).or_insert((0, 1, false));
            match k {
                "Size" => e.0 = v.parse().unwrap_or(0),
                "Scale" => e.1 = v.parse().unwrap_or(1),
                "Type" => e.2 = v == "Scalable",
                _ => {}
            }
        }
    }
    dirs.dedup();
    let rank = |d: &String| {
        let (size, scale, scalable) = info
            .get(d)
            .copied()
            .filter(|(size, _, scalable)| *size > 0 || *scalable)
            .unwrap_or_else(|| from_name(d));
        let px = size * scale.max(1);
        match (scalable, px) {
            (true, _) => 0,
            (false, px) if px >= WANTED => 1 + px - WANTED,
            (false, px) => 10_000 + WANTED - px,
        }
    };
    dirs.sort_by_key(rank);
    index.dirs = dirs;
    index
}

/// Size, scale and scalable from a folder's name ("48x48/apps",
/// "24x24@2/status", "scalable/apps"), for themes that don't say.
fn from_name(dir: &str) -> (u32, u32, bool) {
    let first = dir.split('/').next().unwrap_or_default();
    if first == "scalable" || first == "symbolic" {
        return (0, 1, true);
    }
    let (size, scale) = first.split_once('@').unwrap_or((first, "1"));
    let size = size
        .split('x')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (size, scale.parse().unwrap_or(1), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_from_folder_names() {
        assert_eq!(from_name("48x48/apps"), (48, 1, false));
        assert_eq!(from_name("24x24@2/status"), (24, 2, false));
        assert_eq!(from_name("scalable/apps"), (0, 1, true));
        let index = parse_index("[Icon Theme]\nDirectories=16x16/apps,256x256/apps,48x48/apps\n");
        assert_eq!(index.dirs, ["48x48/apps", "256x256/apps", "16x16/apps"]);
    }

    #[test]
    fn ranks_theme_folders() {
        let index = parse_index(
            "[Icon Theme]\nName=T\nInherits=hicolor\nDirectories=16x16/apps,48x48/apps,scalable/apps,256x256/apps,32x32/apps\n\
             [16x16/apps]\nSize=16\n[48x48/apps]\nSize=48\n[scalable/apps]\nSize=48\nType=Scalable\n\
             [256x256/apps]\nSize=256\n[32x32/apps]\nSize=32\n",
        );
        assert_eq!(index.inherits, ["hicolor"]);
        assert_eq!(
            index.dirs,
            [
                "scalable/apps",
                "48x48/apps",
                "256x256/apps",
                "32x32/apps",
                "16x16/apps"
            ]
        );
    }

    #[test]
    fn converts_argb() {
        // Half-transparent red, 1x1, as ARGB.
        let image = from_argb(&[(1, 1, vec![128, 255, 0, 0])]).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert!(from_argb(&[(2, 2, vec![0; 3])]).is_none());
    }
}
