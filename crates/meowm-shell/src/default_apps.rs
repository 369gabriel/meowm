//! Default apps: what opens web links, folders, pictures and so on. Read and
//! written the way `xdg-open` and GLib apps look them up, in `mimeapps.list`
//! files (freedesktop's MIME Applications Associations spec). The terminal
//! is meowm's own `general.terminal`; see `terminal_command`.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::services::{apps::DesktopApp, icons::data_dirs};

const GROUP: &str = "[Default Applications]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Web,
    Mail,
    Files,
    Text,
    Pictures,
    Videos,
    Music,
    Pdf,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Web,
        Self::Mail,
        Self::Files,
        Self::Text,
        Self::Pictures,
        Self::Videos,
        Self::Music,
        Self::Pdf,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Web => "Web browser",
            Self::Mail => "Email",
            Self::Files => "Files",
            Self::Text => "Text editor",
            Self::Pictures => "Pictures",
            Self::Videos => "Videos",
            Self::Music => "Music",
            Self::Pdf => "PDF documents",
        }
    }

    /// The types it sets; the first is the one its current app is read from.
    pub fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::Web => &[
                "x-scheme-handler/http",
                "x-scheme-handler/https",
                "text/html",
                "application/xhtml+xml",
            ],
            Self::Mail => &["x-scheme-handler/mailto"],
            Self::Files => &["inode/directory"],
            Self::Text => &["text/plain"],
            Self::Pictures => &[
                "image/png",
                "image/jpeg",
                "image/gif",
                "image/webp",
                "image/avif",
                "image/bmp",
                "image/tiff",
            ],
            Self::Videos => &[
                "video/mp4",
                "video/x-matroska",
                "video/webm",
                "video/quicktime",
                "video/x-msvideo",
                "video/mpeg",
                "video/ogg",
            ],
            Self::Music => &[
                "audio/mpeg",
                "audio/flac",
                "audio/ogg",
                "audio/x-vorbis+ogg",
                "audio/opus",
                "audio/x-wav",
                "audio/mp4",
                "audio/aac",
            ],
            Self::Pdf => &["application/pdf"],
        }
    }

    /// Whether an app opening `mime_types` is offered for it. A browser
    /// must open web links: editors open HTML files too.
    pub fn offered_by(self, mime_types: &[String]) -> bool {
        let has = |m: &str| mime_types.iter().any(|t| t == m);
        match self {
            Self::Web => has("x-scheme-handler/http"),
            _ => self.mime_types().iter().any(|m| has(m)),
        }
    }
}

/// What the settings page shows.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Defaults {
    /// The app opening each kind (in `Kind::ALL`'s order), by desktop file ID.
    pub chosen: Vec<Option<String>>,
    /// Where none is chosen, the app `xdg-open` falls back to.
    pub fallback: Vec<Option<String>>,
    /// Why the last change didn't take.
    pub error: Option<String>,
}

impl Defaults {
    pub fn chosen(&self, kind: Kind) -> Option<&str> {
        let i = Kind::ALL.iter().position(|k| *k == kind)?;
        self.chosen.get(i)?.as_deref()
    }

    pub fn fallback(&self, kind: Kind) -> Option<&str> {
        let i = Kind::ALL.iter().position(|k| *k == kind)?;
        self.fallback.get(i)?.as_deref()
    }
}

/// Reads the current choices.
pub fn read() -> Defaults {
    let lists = lists();
    let caches: Vec<PathBuf> = data_dirs()
        .into_iter()
        .map(|d| d.join("applications/mimeinfo.cache"))
        .collect();
    let mut defaults = Defaults::default();
    for kind in Kind::ALL {
        let mime = kind.mime_types()[0];
        let chosen = lookup(&lists, mime, installed).map(|(id, _)| id);
        let fallback = match chosen {
            Some(_) => None,
            None => fallback(&lists, &caches, mime, installed),
        };
        defaults.chosen.push(chosen);
        defaults.fallback.push(fallback);
    }
    defaults
}

/// Makes `id` open everything `kind` covers, in the user's
/// `mimeapps.list`, and reads the choices back.
pub fn set(kind: Kind, id: &str) -> Defaults {
    let path = user_list();
    let mut defaults = match write(&path, kind.mime_types(), id) {
        Ok(()) => read(),
        Err(err) => Defaults {
            error: Some(err),
            ..read()
        },
    };
    // A file looked at first may still name another app.
    if defaults.error.is_none()
        && let Some((other, file)) = lookup(&lists(), kind.mime_types()[0], installed)
        && other != id
        && file != path
    {
        defaults.error = Some(format!(
            "{} still names {other} for these, and comes before {}",
            tilde(&file),
            tilde(&path)
        ));
    }
    defaults
}

fn write(path: &Path, mime_types: &[&str], id: &str) -> Result<(), String> {
    let shown = tilde(path);
    // home-manager links it to a read-only file; replacing the link would
    // undo that silently.
    if path.is_symlink() {
        return Err(format!(
            "{shown} is a link (managed by home-manager?): change it there"
        ));
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("cannot read {shown}: {err}")),
    };
    let new = set_defaults(&text, mime_types, id);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", tilde(dir)))?;
    }
    // Written whole, then put in place, so a reader never sees half of it.
    let tmp = path.with_file_name(".mimeapps.list.meowm");
    fs::write(&tmp, new)
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("cannot write {shown}: {e}"))
}

/// `mimeapps.list` with `mime_types` set to `id` under
/// `[Default Applications]`; everything else as it was.
pub fn set_defaults(text: &str, mime_types: &[&str], id: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let line = |m: &str| format!("{m}={id};");
    let Some(start) = lines.iter().position(|l| l.trim() == GROUP) else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(GROUP.to_owned());
        lines.extend(mime_types.iter().map(|m| line(m)));
        return lines.join("\n") + "\n";
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let mut missing: Vec<&str> = mime_types.to_vec();
    let mut keep = Vec::with_capacity(end - start);
    for l in lines.drain(start + 1..end) {
        let key = l.split_once('=').map(|(k, _)| k.trim());
        match key.and_then(|k| missing.iter().position(|m| *m == k)) {
            Some(i) => keep.push(line(missing.remove(i))),
            // Set already, earlier in the group: the first one counts.
            None if key.is_some_and(|k| mime_types.contains(&k)) => {}
            None => keep.push(l),
        }
    }
    // New ones after the group's last entry, before blank lines.
    let at = keep
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(0, |i| i + 1);
    keep.splice(at..at, missing.iter().map(|m| line(m)));
    lines.splice(start + 1..start + 1, keep);
    lines.join("\n") + "\n"
}

/// The app for `mime`: the first installed one under `[Default
/// Applications]` in the first file naming one, and that file.
pub fn lookup(
    lists: &[PathBuf],
    mime: &str,
    installed: impl Fn(&str) -> bool,
) -> Option<(String, PathBuf)> {
    lists.iter().find_map(|path| {
        let text = fs::read_to_string(path).ok()?;
        defaults_in(&text, mime)
            .into_iter()
            .find(|id| installed(id))
            .map(|id| (id, path.clone()))
    })
}

/// With nothing chosen, what opens `mime` anyway: the first installed app
/// the user associated with it, else the first one installed apps declare
/// (`mimeinfo.cache`, as `update-desktop-database` writes it).
pub fn fallback(
    lists: &[PathBuf],
    caches: &[PathBuf],
    mime: &str,
    installed: impl Fn(&str) -> bool,
) -> Option<String> {
    let in_files = |files: &[PathBuf], group: &str| {
        files.iter().find_map(|path| {
            let text = fs::read_to_string(path).ok()?;
            listed_in(&text, group, mime)
                .into_iter()
                .find(|id| installed(id))
        })
    };
    in_files(lists, "[Added Associations]").or_else(|| in_files(caches, "[MIME Cache]"))
}

/// The apps `text` lists for `mime` under `[Default Applications]`.
pub fn defaults_in(text: &str, mime: &str) -> Vec<String> {
    listed_in(text, GROUP, mime)
}

/// The apps `text` lists for `mime` in `group`.
fn listed_in(text: &str, group: &str, mime: &str) -> Vec<String> {
    let mut in_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_group = line == group;
        } else if in_group
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == mime
        {
            return v
                .split(';')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }
    Vec::new()
}

/// The files to look in, first first: the user's, the system's, then the
/// ones beside the desktop entries; each desktop's own (`meowm-mimeapps.list`)
/// before the shared one.
fn lists() -> Vec<PathBuf> {
    let desktops: Vec<String> = env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let config_dirs = env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    let mut dirs = vec![config_home()];
    dirs.extend(
        config_dirs
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    );
    dirs.extend(data_dirs().into_iter().map(|d| d.join("applications")));
    dirs.iter()
        .flat_map(|dir| {
            desktops
                .iter()
                .map(|d| dir.join(format!("{d}-mimeapps.list")))
                .chain(std::iter::once(dir.join("mimeapps.list")))
        })
        .collect()
}

fn config_home() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Where choices are written.
fn user_list() -> PathBuf {
    config_home().join("mimeapps.list")
}

/// Whether a desktop file with this ID is installed, shown in menus or not.
fn installed(id: &str) -> bool {
    data_dirs().iter().any(|d| {
        let apps = d.join("applications");
        // `sub-x.desktop` may be `sub/x.desktop`.
        apps.join(id).is_file()
            || id
                .split_once('-')
                .is_some_and(|(sub, rest)| apps.join(sub).join(rest).is_file())
    })
}

fn tilde(path: &Path) -> String {
    let home = home();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// Terminals, for `general.terminal`.
pub fn is_terminal(app: &DesktopApp) -> bool {
    app.categories.iter().any(|c| c == "TerminalEmulator")
}

/// `general.terminal` for a terminal's desktop entry: its command line, the
/// program by name when it's in PATH (a Nix store path would go stale).
pub fn terminal_command(app: &DesktopApp) -> String {
    let mut args = app.exec.clone();
    if let Some(first) = args.first_mut()
        && first.starts_with('/')
        && let Some(name) = Path::new(first.as_str())
            .file_name()
            .and_then(|n| n.to_str())
        && which(name).is_some_and(|p| same_file(&p, Path::new(first.as_str())))
    {
        *first = name.to_owned();
    }
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

/// The program `general.terminal` runs, by file name: `kitty`.
pub fn program(command: &str) -> Option<String> {
    let args = meowm_ipc::split_command_line(command).ok()?;
    let first = args.first()?;
    Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
}

fn which(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// One argument, quoted when meowm would otherwise split it.
fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        arg.to_owned()
    } else if !arg.contains('\'') {
        format!("'{arg}'")
    } else {
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_group_to_an_empty_file() {
        assert_eq!(
            set_defaults("", &["text/plain"], "nvim.desktop"),
            "[Default Applications]\ntext/plain=nvim.desktop;\n"
        );
    }

    #[test]
    fn adds_the_group_after_others() {
        let text = "[Added Associations]\nimage/png=feh.desktop;\n\n";
        assert_eq!(
            set_defaults(text, &["inode/directory"], "thunar.desktop"),
            "[Added Associations]\nimage/png=feh.desktop;\n\n\
             [Default Applications]\ninode/directory=thunar.desktop;\n"
        );
    }

    #[test]
    fn replaces_in_place_and_keeps_the_rest() {
        let text = "# mine\n[Default Applications]\n\
                    x-scheme-handler/http=firefox.desktop\n\
                    application/pdf=zathura.desktop\n\n\
                    [Added Associations]\nx-scheme-handler/https=firefox.desktop;\n";
        let out = set_defaults(
            text,
            &["x-scheme-handler/http", "x-scheme-handler/https"],
            "brave-browser.desktop",
        );
        assert_eq!(
            out,
            "# mine\n[Default Applications]\n\
             x-scheme-handler/http=brave-browser.desktop;\n\
             application/pdf=zathura.desktop\n\
             x-scheme-handler/https=brave-browser.desktop;\n\n\
             [Added Associations]\nx-scheme-handler/https=firefox.desktop;\n"
        );
    }

    #[test]
    fn drops_repeated_keys() {
        let text = "[Default Applications]\ntext/plain=a.desktop\ntext/plain=b.desktop\n";
        assert_eq!(
            set_defaults(text, &["text/plain"], "c.desktop"),
            "[Default Applications]\ntext/plain=c.desktop;\n"
        );
    }

    #[test]
    fn reads_the_list_of_one_type() {
        let text = "[Added Associations]\ntext/plain=x.desktop;\n\
                    [Default Applications]\ntext/plain = a.desktop;b.desktop;\n";
        assert_eq!(defaults_in(text, "text/plain"), ["a.desktop", "b.desktop"]);
        assert!(defaults_in(text, "image/png").is_empty());
    }

    #[test]
    fn looks_up_the_first_installed_app_in_the_first_file_naming_one() {
        let dir = env::temp_dir().join(format!("meowm-mimeapps-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.list"), dir.join("b.list"));
        fs::write(&a, "[Default Applications]\ntext/plain=gone.desktop;\n").unwrap();
        fs::write(
            &b,
            "[Default Applications]\ntext/plain=gone.desktop;nvim.desktop;\n",
        )
        .unwrap();
        let lists = [dir.join("missing.list"), a, b.clone()];
        let found = lookup(&lists, "text/plain", |id| id == "nvim.desktop");
        assert_eq!(found, Some(("nvim.desktop".into(), b)));
        assert_eq!(lookup(&lists, "image/png", |_| true), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn falls_back_to_associations_then_the_cache() {
        let dir = env::temp_dir().join(format!("meowm-fallback-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (list, cache) = (dir.join("mimeapps.list"), dir.join("mimeinfo.cache"));
        fs::write(&list, "[Added Associations]\nimage/png=feh.desktop;\n").unwrap();
        fs::write(
            &cache,
            "[MIME Cache]\ninode/directory=gone.desktop;zathura-cb.desktop;\nimage/png=eog.desktop;\n",
        )
        .unwrap();
        let (lists, caches) = ([list], [cache]);
        let has = |id: &str| id != "gone.desktop";
        assert_eq!(
            fallback(&lists, &caches, "image/png", has).as_deref(),
            Some("feh.desktop")
        );
        assert_eq!(
            fallback(&lists, &caches, "inode/directory", has).as_deref(),
            Some("zathura-cb.desktop")
        );
        assert_eq!(fallback(&lists, &caches, "text/plain", has), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn web_needs_links_others_any_type() {
        let v = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(!Kind::Web.offered_by(&v(&["text/html"])));
        assert!(Kind::Web.offered_by(&v(&["text/html", "x-scheme-handler/http"])));
        assert!(Kind::Videos.offered_by(&v(&["video/webm"])));
        assert!(!Kind::Music.offered_by(&v(&["video/webm"])));
    }

    #[test]
    fn quotes_only_what_would_split() {
        assert_eq!(quote("kitty"), "kitty");
        assert_eq!(quote("--title=a b"), "'--title=a b'");
        assert_eq!(quote("it's"), "\"it's\"");
        assert_eq!(program("'/x y/foot' --server"), Some("foot".into()));
        assert_eq!(program("kitty -1"), Some("kitty".into()));
    }
}
