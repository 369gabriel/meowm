//! Changing `meowm.toml` from the settings window. Each change is written
//! into the file the user already has, keeping its comments and layout;
//! meowm notices and reloads it (and tells the shell to).

use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

/// A value to write.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// An array of strings.
    List(Vec<String>),
    /// Takes the key out: back to the built-in default.
    Unset,
}

/// Sets `keys` (`["input", "touchpad", "tap"]`) in the config at `path`.
pub fn set(path: &Path, keys: &[&str], setting: &Setting) -> Result<(), String> {
    let text = read(path)?;
    let new = set_in(&text, keys, setting)?;
    if new == text {
        return Ok(());
    }
    write(path, &new)
}

/// The config at `path` as text (empty when there is none yet).
pub fn read(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Replaces the config at `path` with `text`.
pub fn write(path: &Path, text: &str) -> Result<(), String> {
    // A symlink into someone's dotfiles stays one: the file it points to
    // is the one replaced.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    write_atomically(&target, text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", target.display()))
}

/// Writes a new file next to `path` and renames it over `path`. meowm
/// reloads the config whenever it changes, so it must never see half a
/// file (an empty config is valid: every default), and a crash mid-write
/// must not leave one behind.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("not a file name"))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        // Keep the old file's permissions (it may be private).
        if let Ok(meta) = std::fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The config `text` with `keys` set.
pub fn set_in(text: &str, keys: &[&str], setting: &Setting) -> Result<String, String> {
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("the config can't be read: {e}"))?;
    let Some((last, tables)) = keys.split_last() else {
        return Err("no key given".into());
    };
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for key in tables {
        if table.get(key).is_none() {
            if matches!(setting, Setting::Unset) {
                return Ok(doc.to_string());
            }
            let mut t = Table::new();
            t.set_implicit(true);
            table.insert(key, Item::Table(t));
        }
        table = table
            .get_mut(key)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("`{key}` in the config isn't a table"))?;
    }
    let mut value = match setting {
        Setting::Bool(b) => Value::from(*b),
        Setting::Int(i) => Value::from(*i),
        Setting::Float(f) => Value::from((f * 1000.0).round() / 1000.0),
        Setting::Str(s) => Value::from(s.as_str()),
        Setting::List(l) => Value::Array(l.iter().map(String::as_str).collect()),
        Setting::Unset => {
            table.remove(last);
            return Ok(doc.to_string());
        }
    };
    match table.get_mut(last) {
        Some(Item::Value(old)) => {
            // Keep the spacing and the comment after it.
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        _ => {
            table.insert(last, Item::Value(value));
        }
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_comments_and_changes_only_the_value() {
        let text = "# mine\n[input.keyboard]\nrepeat_delay = 600       # ms\nrepeat_rate = 25\n";
        let new = set_in(
            text,
            &["input", "keyboard", "repeat_delay"],
            &Setting::Int(300),
        )
        .unwrap();
        assert_eq!(
            new,
            "# mine\n[input.keyboard]\nrepeat_delay = 300       # ms\nrepeat_rate = 25\n"
        );
    }

    #[test]
    fn adds_missing_tables_and_keys() {
        let text = "[input.keyboard]\nrepeat_rate = 25\n";
        let new = set_in(text, &["input", "touchpad", "tap"], &Setting::Bool(false)).unwrap();
        let parsed: DocumentMut = new.parse().unwrap();
        assert_eq!(parsed["input"]["touchpad"]["tap"].as_bool(), Some(false));
        assert_eq!(
            parsed["input"]["keyboard"]["repeat_rate"].as_integer(),
            Some(25)
        );
        assert!(new.contains("[input.touchpad]"), "{new}");
        // Into an empty file too.
        let new = set_in("", &["layout", "dynamic_workspaces"], &Setting::Bool(true)).unwrap();
        assert_eq!(new, "[layout]\ndynamic_workspaces = true\n");
    }

    #[test]
    fn inline_tables_and_unset() {
        let text = "[layout]\ngaps = { inner = 1, outer = 0 }\n[idle]\nlock = \"5m\"\n";
        let new = set_in(text, &["layout", "gaps", "inner"], &Setting::Int(8)).unwrap();
        assert!(new.contains("gaps = { inner = 8, outer = 0 }"), "{new}");
        let new = set_in(&new, &["idle", "lock"], &Setting::Unset).unwrap();
        assert!(!new.contains("lock ="), "{new}");
        // Unsetting what isn't there changes nothing.
        assert_eq!(set_in("", &["idle", "dim"], &Setting::Unset).unwrap(), "");
    }

    #[test]
    fn lists_of_strings() {
        let text = "[wallpaper]\nmode = \"fill\"\n";
        let new = set_in(
            text,
            &["wallpaper", "folders"],
            &Setting::List(vec!["~/Art".into(), "/srv/pics".into()]),
        )
        .unwrap();
        assert_eq!(
            new,
            "[wallpaper]\nmode = \"fill\"\nfolders = [\"~/Art\", \"/srv/pics\"]\n"
        );
    }

    #[test]
    fn writes_through_symlinks() {
        let dir = std::env::temp_dir().join(format!("meowm-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.toml");
        let link = dir.join("meowm.toml");
        std::fs::write(&real, "[layout]\nglobal = false\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        set(&link, &["layout", "global"], &Setting::Bool(true)).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            "[layout]\nglobal = true\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_the_file_whole_and_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("meowm-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meowm.toml");
        std::fs::write(&path, "[layout]\nglobal = false\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        set(&path, &["layout", "global"], &Setting::Bool(true)).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Only the config is left: no temporary file.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["meowm.toml"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
