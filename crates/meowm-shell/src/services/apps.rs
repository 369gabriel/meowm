//! Installed apps for the launcher: desktop entries from every
//! `applications` folder, with their icons, read on a thread of their own;
//! plus fuzzy search and the launch history ("frecency") on the UI side.

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use meowm_config::Color;
use meowm_ui::Image;
use nucleo_matcher::{
    Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use tracing::{debug, warn};

use super::{Update, Updates, icons::IconLoader};

#[derive(Debug, Clone)]
pub struct DesktopApp {
    /// The desktop file ID: `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: Vec<String>,
    /// What to run, field codes resolved.
    pub exec: Vec<String>,
    pub terminal: bool,
    /// Working folder.
    pub path: Option<String>,
    pub icon: Option<Image>,
    /// The file types it opens (`MimeType`), for default apps.
    pub mime_types: Vec<String>,
    /// Its `Categories`: `TerminalEmulator`...
    pub categories: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AppsRequest {
    /// Read the desktop entries again.
    Scan,
    Settings {
        theme: String,
        fg: Color,
    },
}

pub struct AppsHandle(mpsc::Sender<AppsRequest>);

impl AppsHandle {
    pub fn send(&self, r: AppsRequest) {
        let _ = self.0.send(r);
    }
}

/// Starts the thread; it scans once right away.
pub fn start(updates: Updates) -> Option<AppsHandle> {
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new().name("apps".into()).spawn(move || {
        let mut loader = IconLoader::new("", Color::rgb(0xcd, 0xd6, 0xf4));
        while let Ok(first) = rx.recv() {
            let mut scan = false;
            for r in std::iter::once(first).chain(rx.try_iter()) {
                match r {
                    AppsRequest::Scan => scan = true,
                    AppsRequest::Settings { theme, fg } => {
                        loader = IconLoader::new(&theme, fg);
                        scan = true;
                    }
                }
            }
            if scan {
                let started = std::time::Instant::now();
                let apps = scan_apps(&mut loader);
                debug!("{} apps read in {:?}", apps.len(), started.elapsed());
                updates.send(Update::Apps(Arc::new(apps)));
            }
        }
    });
    match spawned {
        Ok(_) => Some(AppsHandle(tx)),
        Err(err) => {
            warn!("cannot start the apps thread: {err}");
            None
        }
    }
}

/// Every app to show, by name.
fn scan_apps(loader: &mut IconLoader) -> Vec<DesktopApp> {
    let desktops: Vec<String> = env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let locale = locale();
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in super::icons::data_dirs() {
        let root = dir.join("applications");
        let mut files = Vec::new();
        collect(&root, &root, 0, &mut files);
        files.sort();
        for (id, path) in files {
            // The first folder's file wins, even a hidden one.
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Some(entry) = parse_entry(&text, &locale) else {
                continue;
            };
            if !entry.shown(&desktops) {
                continue;
            }
            let icon = loader.named(&entry.icon, None);
            let file = path.to_string_lossy();
            let Some(exec) = exec_args(&entry.exec, &entry.name, &entry.icon, &file) else {
                debug!("{}: cannot read its Exec line", path.display());
                continue;
            };
            if exec.is_empty() {
                continue;
            }
            apps.push(DesktopApp {
                id,
                name: entry.name,
                generic: entry.generic,
                comment: entry.comment,
                keywords: entry.keywords,
                exec,
                terminal: entry.terminal,
                path: Some(entry.path).filter(|p| !p.is_empty()),
                icon,
                mime_types: entry.mime_types,
                categories: entry.categories,
            });
        }
    }
    apps.sort_by_cached_key(|a| a.name.to_lowercase());
    apps
}

/// `.desktop` files under `root`, with their IDs (`sub/x.desktop` is
/// `sub-x.desktop`).
fn collect(root: &Path, dir: &Path, depth: u32, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            if depth < 4 {
                collect(root, &path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|x| x == "desktop")
            && let Ok(rel) = path.strip_prefix(root)
        {
            let id = rel.to_string_lossy().replace('/', "-");
            out.push((id, path));
        }
    }
}

/// The locale's language tags, most specific first: `pt_BR`, `pt`.
fn locale() -> Vec<String> {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|k| env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    let base = raw.split(['.', '@']).next().unwrap_or_default();
    if base.is_empty() || base == "C" || base == "POSIX" {
        return Vec::new();
    }
    let mut tags = vec![base.to_owned()];
    if let Some((lang, _)) = base.split_once('_') {
        tags.push(lang.to_owned());
    }
    tags
}

#[derive(Debug, Default, PartialEq)]
struct Entry {
    kind: String,
    name: String,
    generic: String,
    comment: String,
    keywords: Vec<String>,
    exec: String,
    try_exec: String,
    icon: String,
    path: String,
    terminal: bool,
    no_display: bool,
    hidden: bool,
    only_show_in: Vec<String>,
    not_show_in: Vec<String>,
    mime_types: Vec<String>,
    categories: Vec<String>,
}

impl Entry {
    /// Whether the launcher lists it.
    fn shown(&self, desktops: &[String]) -> bool {
        let lower =
            |l: &[String]| -> Vec<String> { l.iter().map(|d| d.to_ascii_lowercase()).collect() };
        let only = lower(&self.only_show_in);
        let not = lower(&self.not_show_in);
        self.kind == "Application"
            && !self.no_display
            && !self.hidden
            && !self.exec.is_empty()
            && !self.name.is_empty()
            && (only.is_empty() || desktops.iter().any(|d| only.contains(d)))
            && !desktops.iter().any(|d| not.contains(d))
            && (self.try_exec.is_empty() || in_path(&self.try_exec))
    }
}

fn in_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// The `[Desktop Entry]` group, values in the best language.
fn parse_entry(text: &str, locale: &[String]) -> Option<Entry> {
    let mut entry = Entry::default();
    // (key, language rank: lower is better; usize::MAX is unlocalized).
    let mut ranks: HashMap<&str, usize> = HashMap::new();
    let mut in_group = false;
    let mut found = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            found |= in_group;
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let (key, rank) = match key.split_once('[') {
            Some((k, lang)) => {
                let lang = lang.trim_end_matches(']');
                match locale.iter().position(|l| l == lang) {
                    Some(r) => (k, r),
                    None => continue,
                }
            }
            None => (key, usize::MAX),
        };
        let slot = match key {
            "Name" | "GenericName" | "Comment" | "Keywords" => {
                let best = ranks.entry(key).or_insert(usize::MAX);
                if rank > *best {
                    continue;
                }
                *best = rank;
                key
            }
            other => other,
        };
        let v = unescape(value);
        let truthy = v == "true";
        match slot {
            "Type" => entry.kind = v,
            "Name" => entry.name = v,
            "GenericName" => entry.generic = v,
            "Comment" => entry.comment = v,
            "Keywords" => entry.keywords = list(&v),
            "Exec" => entry.exec = v,
            "TryExec" => entry.try_exec = v,
            "Icon" => entry.icon = v,
            "Path" => entry.path = v,
            "Terminal" => entry.terminal = truthy,
            "NoDisplay" => entry.no_display = truthy,
            "Hidden" => entry.hidden = truthy,
            "OnlyShowIn" => entry.only_show_in = list(&v),
            "NotShowIn" => entry.not_show_in = list(&v),
            "MimeType" => entry.mime_types = list(&v),
            "Categories" => entry.categories = list(&v),
            _ => {}
        }
    }
    found.then_some(entry)
}

/// `\s`, `\n`, `\t`, `\r` and `\\` in values.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            // `\;` in lists stays for `list` to see.
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn list(v: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.as_str().starts_with(';') => {
                chars.next();
                cur.push(';');
            }
            ';' => items.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    items.push(cur);
    items.retain(|s| !s.trim().is_empty());
    items
}

/// The `Exec` line as arguments: quoting per the spec, `%f %F %u %U`
/// dropped (no files to open), `%i %c %k` filled in.
fn exec_args(exec: &str, name: &str, icon: &str, file: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => cur.push(chars.next()?),
                        c => cur.push(c),
                    }
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    let mut args = Vec::new();
    for word in words {
        match word.as_str() {
            "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => continue,
            "%i" => {
                if !icon.is_empty() {
                    args.push("--icon".to_owned());
                    args.push(icon.to_owned());
                }
                continue;
            }
            _ => {}
        }
        let mut out = String::new();
        let mut cs = word.chars();
        while let Some(c) = cs.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match cs.next() {
                Some('%') => out.push('%'),
                Some('c') => out.push_str(name),
                Some('k') => out.push_str(file),
                Some('i') => out.push_str(icon),
                _ => {}
            }
        }
        args.push(out);
    }
    Some(args)
}

// ------------------------------------------------------------- search --

/// How often and how lately each app was started, kept in
/// `$XDG_STATE_HOME/meowm/launcher-history`.
#[derive(Default)]
pub struct History {
    /// ID → (launches, last launch in Unix seconds).
    entries: HashMap<String, (u32, u64)>,
    path: Option<PathBuf>,
}

impl History {
    pub fn load() -> Self {
        let path = state_dir().map(|d| d.join("launcher-history"));
        let mut entries = HashMap::new();
        if let Some(text) = path.as_ref().and_then(|p| fs::read_to_string(p).ok()) {
            for line in text.lines() {
                let mut parts = line.split('\t');
                let (Some(id), Some(n), Some(t)) = (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if let (Ok(n), Ok(t)) = (n.parse(), t.parse()) {
                    entries.insert(id.to_owned(), (n, t));
                }
            }
        }
        Self { entries, path }
    }

    pub fn record(&mut self, id: &str) {
        let now = unix_now();
        let e = self.entries.entry(id.to_owned()).or_insert((0, now));
        e.0 = e.0.saturating_add(1);
        e.1 = now;
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let mut lines: Vec<(&String, &(u32, u64))> = self.entries.iter().collect();
        lines.sort();
        let text: String = lines
            .into_iter()
            .map(|(id, (n, t))| format!("{id}\t{n}\t{t}\n"))
            .collect();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Err(err) = fs::write(path, text) {
            debug!("cannot save the launcher history: {err}");
        }
    }

    /// Launches, weighted by how long ago the last one was.
    pub fn score(&self, id: &str, now: u64) -> f64 {
        let Some(&(n, last)) = self.entries.get(id) else {
            return 0.0;
        };
        let days = now.saturating_sub(last) / 86_400;
        let weight = match days {
            0..4 => 100.0,
            4..14 => 70.0,
            14..31 => 50.0,
            31..90 => 30.0,
            _ => 10.0,
        };
        f64::from(n) * weight
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn state_dir() -> Option<PathBuf> {
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("meowm"))
}

/// Fuzzy search over apps' names (and generic names, keywords, commands).
pub struct Search {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(nucleo_matcher::Config::DEFAULT),
            buf: Vec::new(),
        }
    }
}

impl Search {
    /// Indices into `apps`, best first. An empty query lists everything,
    /// most used first.
    pub fn run(
        &mut self,
        apps: &[DesktopApp],
        query: &str,
        history: Option<&History>,
    ) -> Vec<usize> {
        let now = unix_now();
        let frecency = |a: &DesktopApp| history.map_or(0.0, |h| h.score(&a.id, now));
        let query = query.trim();
        if query.is_empty() {
            let mut all: Vec<(usize, f64)> = apps
                .iter()
                .enumerate()
                .map(|(i, a)| (i, frecency(a)))
                .collect();
            // Stable: equal scores stay in name order.
            all.sort_by(|a, b| b.1.total_cmp(&a.1));
            return all.into_iter().map(|(i, _)| i).collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let lower = query.to_lowercase();
        let mut scored: Vec<(usize, f64)> = Vec::new();
        for (i, app) in apps.iter().enumerate() {
            let mut score = |text: &str| -> Option<f64> {
                if text.is_empty() {
                    return None;
                }
                pattern
                    .score(Utf32Str::new(text, &mut self.buf), &mut self.matcher)
                    .map(f64::from)
            };
            let mut best = score(&app.name);
            if let Some(s) = &mut best {
                let name = app.name.to_lowercase();
                if name.starts_with(&lower) {
                    *s += 60.0;
                } else if name.split_whitespace().any(|w| w.starts_with(&lower)) {
                    *s += 30.0;
                }
            }
            let program = app
                .exec
                .first()
                .map(|p| p.rsplit('/').next().unwrap_or(p).to_owned())
                .unwrap_or_default();
            let others = [app.generic.as_str(), program.as_str()]
                .into_iter()
                .chain(app.keywords.iter().map(String::as_str));
            for other in others {
                if let Some(s) = score(other) {
                    let s = s * 0.6;
                    best = Some(best.map_or(s, |b: f64| b.max(s)));
                }
            }
            if let Some(s) = best {
                scored.push((i, s + frecency(app).min(300.0) / 6.0));
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.into_iter().map(|(i, _)| i).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = "[Desktop Entry]
Type=Application
Name=Firefox
Name[pt_BR]=Navegador Firefox
GenericName=Web Browser
Keywords=Internet;WWW;
Exec=firefox --name firefox %U
Icon=firefox

[Desktop Action new-window]
Name=New Window
Exec=firefox --new-window %U
";

    #[test]
    fn entries_use_the_locale() {
        let e = parse_entry(FIREFOX, &["pt_BR".into(), "pt".into()]).unwrap();
        assert_eq!(e.name, "Navegador Firefox");
        assert_eq!(e.exec, "firefox --name firefox %U");
        assert_eq!(e.keywords, ["Internet", "WWW"]);
        let e = parse_entry(FIREFOX, &[]).unwrap();
        assert_eq!(e.name, "Firefox");
        assert!(e.shown(&["meowm".into()]));
    }

    #[test]
    fn hidden_and_foreign_entries_are_skipped() {
        let mut e = parse_entry(FIREFOX, &[]).unwrap();
        e.only_show_in = vec!["GNOME".into()];
        assert!(!e.shown(&["meowm".into()]));
        assert!(e.shown(&["gnome".into()]));
        e.only_show_in.clear();
        e.no_display = true;
        assert!(!e.shown(&[]));
    }

    #[test]
    fn exec_lines_are_split() {
        let args = |s: &str| exec_args(s, "App", "app-icon", "/x.desktop").unwrap();
        assert_eq!(args("firefox %U"), ["firefox"]);
        assert_eq!(
            args("\"/opt/my app/run\" --x %f"),
            ["/opt/my app/run", "--x"]
        );
        assert_eq!(
            args("prog %i --title=%c 100%%"),
            ["prog", "--icon", "app-icon", "--title=App", "100%"]
        );
        assert_eq!(
            args("sh -c \"echo \\\"hi\\\"\""),
            ["sh", "-c", "echo \"hi\""]
        );
        assert!(exec_args("\"unclosed", "", "", "").is_none());
    }

    #[test]
    fn values_unescape() {
        assert_eq!(unescape("a\\sb\\\\c"), "a b\\c");
        assert_eq!(list(r"a;b\;c;"), ["a", "b;c"]);
    }

    fn app(name: &str, exec: &str) -> DesktopApp {
        DesktopApp {
            id: format!("{exec}.desktop"),
            name: name.into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: vec![exec.into()],
            terminal: false,
            path: None,
            icon: None,
            mime_types: Vec::new(),
            categories: Vec::new(),
        }
    }

    #[test]
    fn search_ranks_name_prefixes_first() {
        let apps = vec![
            app("Files", "nautilus"),
            app("Firefox", "firefox"),
            app("Profile Manager", "prof"),
        ];
        let mut s = Search::default();
        let found = s.run(&apps, "fi", None);
        assert_eq!(apps[found[0]].name, "Files");
        assert_eq!(s.run(&apps, "firef", None), [1]);
        // The command counts too.
        assert_eq!(s.run(&apps, "nautilus", None), [0]);
        assert_eq!(s.run(&apps, "", None).len(), 3);
    }

    #[test]
    fn frecency_lifts_used_apps() {
        let apps = vec![app("Alpha", "a"), app("Beta", "b")];
        let mut h = History::default();
        h.entries.insert("b.desktop".into(), (3, unix_now()));
        let mut s = Search::default();
        assert_eq!(s.run(&apps, "", Some(&h)), [1, 0]);
        assert!(h.score("b.desktop", unix_now()) > h.score("a.desktop", unix_now()));
    }
}
