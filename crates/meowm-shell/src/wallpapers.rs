//! The settings' wallpaper picker: which folders to offer, and the pictures
//! in one.

use std::path::{Path, PathBuf};

use meowm_config::Config;

/// What meowm can show (see `[wallpaper]`).
const EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// More than this in one folder: the first ones, by name.
const MOST: usize = 120;

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `~/x` as a path.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// A path as written in the config: `~/x` when in the home folder.
pub fn tilde(path: &Path) -> String {
    match home().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Folders worth looking in: those of the wallpapers set now, the ones
/// added (`wallpaper.folders`), then the usual places. Only ones that
/// exist, each once.
pub fn folders(config: &Config) -> Vec<PathBuf> {
    let set = config
        .wallpaper
        .path
        .iter()
        .chain(config.output.iter().filter_map(|o| o.wallpaper.as_ref()))
        .filter_map(|p| expand(p).parent().map(Path::to_path_buf));
    let added = config.wallpaper.folders.iter().map(|f| expand(f));
    let usual = home().into_iter().flat_map(|h| {
        [
            "Pictures/Wallpapers",
            "Pictures/wallpapers",
            "Wallpapers",
            "wallpapers",
            ".local/share/wallpapers",
            "Pictures",
        ]
        .map(|p| h.join(p))
    });
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in set.chain(added).chain(usual) {
        let dir = dir.canonicalize().unwrap_or(dir);
        if dir.is_dir() && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

/// The pictures in `folder`, by name.
pub fn scan(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
                && p.is_file()
        })
        .collect();
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out.truncate(MOST);
    out
}

/// `wallpaper.folders` with `folder` added (as `~/x` when in the home
/// folder); `None` if it's there already.
pub fn with_folder(config: &Config, folder: &Path) -> Option<Vec<String>> {
    if added(config, folder).is_some() {
        return None;
    }
    let mut list = config.wallpaper.folders.clone();
    list.push(tilde(folder));
    Some(list)
}

/// `wallpaper.folders` without `folder`; `None` if it isn't one of them.
pub fn without_folder(config: &Config, folder: &Path) -> Option<Vec<String>> {
    let i = added(config, folder)?;
    let mut list = config.wallpaper.folders.clone();
    list.remove(i);
    Some(list)
}

/// Where `folder` is in `wallpaper.folders`.
fn added(config: &Config, folder: &Path) -> Option<usize> {
    let same = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let folder = same(folder.to_path_buf());
    config
        .wallpaper
        .folders
        .iter()
        .position(|f| same(expand(f)) == folder)
}

/// The picker's state.
#[derive(Default)]
pub struct Picker {
    pub folders: Vec<PathBuf>,
    pub folder: usize,
    pub files: Vec<PathBuf>,
    /// Made so far; `None` for files that aren't pictures after all.
    pub thumbs: std::collections::HashMap<PathBuf, Option<meowm_ui::Image>>,
    /// Why a folder couldn't be added.
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths_round_trip() {
        let Some(home) = home() else {
            return;
        };
        let p = home.join("Pictures/a.jpg");
        assert_eq!(tilde(&p), "~/Pictures/a.jpg");
        assert_eq!(expand("~/Pictures/a.jpg"), p);
        assert_eq!(tilde(Path::new("/etc/x.png")), "/etc/x.png");
    }

    #[test]
    fn adds_and_removes_folders_once() {
        let dir = std::env::temp_dir().join(format!("meowm-wpf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = Config::default();
        let list = with_folder(&config, &dir).unwrap();
        assert_eq!(list, [tilde(&dir)]);
        config.wallpaper.folders = list;
        assert!(folders(&config).contains(&dir.canonicalize().unwrap()));
        // Not twice, even written another way.
        assert_eq!(with_folder(&config, &dir.join(".")), None);
        assert_eq!(without_folder(&config, &dir), Some(Vec::new()));
        assert_eq!(without_folder(&config, Path::new("/nowhere")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_pictures_by_name() {
        let dir = std::env::temp_dir().join(format!("meowm-wp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.JPG", "a.png", "notes.txt", "c.webp"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let names: Vec<_> = scan(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["a.png", "b.JPG", "c.webp"]);
    }
}
