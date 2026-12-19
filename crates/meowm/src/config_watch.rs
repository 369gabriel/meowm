//! Reloads the config when its file changes.
//!
//! The parent directory is watched rather than the file, because editors
//! save by writing a new file and renaming it over the old one. If the file
//! is a symlink (dotfiles), the target's directory is watched too.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use meowm_config::{Config, ConfigError};
use notify::{EventKind, RecursiveMode, Watcher};
use smithay::reexports::calloop::{
    LoopHandle, channel,
    timer::{TimeoutAction, Timer},
};
use tracing::{error, info, warn};

use crate::state::State;

/// Keeps the file watcher alive.
pub struct ConfigWatcher {
    _watcher: notify::RecommendedWatcher,
}

pub fn watch(path: &Path, handle: &LoopHandle<'static, State>) -> Option<ConfigWatcher> {
    let mut paths = vec![path.to_owned()];
    if let Ok(target) = std::fs::canonicalize(path)
        && target != path
    {
        paths.push(target);
    }
    let names: Vec<PathBuf> = paths.clone();

    let (tx, rx) = channel::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if event.paths.iter().any(|p| names.contains(p)) {
            let _ = tx.send(());
        }
    })
    .map_err(|e| warn!("cannot watch the config file: {e}"))
    .ok()?;

    let mut watching = false;
    for p in &paths {
        let Some(dir) = p.parent() else { continue };
        if !dir.is_dir() {
            continue;
        }
        match watcher.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => watching = true,
            Err(e) => warn!("cannot watch {}: {e}", dir.display()),
        }
    }
    if !watching {
        info!(
            "{} doesn't exist: config changes need a restart",
            path.parent().unwrap_or(path).display()
        );
        return None;
    }

    // Editors emit several events per save: wait for them to settle.
    let pending = std::rc::Rc::new(std::cell::Cell::new(false));
    let inserted = handle.insert_source(rx, move |event, _, state| {
        if let channel::Event::Msg(()) = event {
            if pending.replace(true) {
                return;
            }
            let pending = pending.clone();
            let _ = state.meow.loop_handle.insert_source(
                Timer::from_duration(Duration::from_millis(50)),
                move |_, _, state| {
                    pending.set(false);
                    state.reload_config(false);
                    TimeoutAction::Drop
                },
            );
        }
    });
    if let Err(e) = inserted {
        warn!("cannot watch the config file: {e}");
        return None;
    }
    Some(ConfigWatcher { _watcher: watcher })
}

/// Loads the config at `path`. A missing file means the defaults.
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let config = Config::load(path)?;
    if config.idle.locker.is_some() {
        warn!(
            "idle.locker is ignored: meowm has its own lock screen now; remove it from {}",
            path.display()
        );
    }
    Ok(config)
}

impl State {
    /// Re-reads the config. Unless `force`, does nothing when the file text
    /// is unchanged.
    pub fn reload_config(&mut self, force: bool) {
        let path = self.meow.config_path.clone();
        let text = std::fs::read_to_string(&path).ok();
        if !force && text == self.meow.config_text {
            // Back to the text that loaded (a broken edit undone): an error
            // shown for it is stale.
            self.meow.services.config_problem(None);
            return;
        }
        match load(&path) {
            Ok(config) => {
                self.meow.config_text = text;
                info!("config reloaded");
                self.meow.services.config_problem(None);
                self.apply_config(config);
            }
            Err(err) => {
                error!("config not reloaded:\n{}", err.detail_with_path());
                self.meow.services.config_problem(Some(&err));
            }
        }
    }

    fn apply_config(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.meow.config, config);
        self.meow.config_generation += 1;
        let new = self.meow.config.clone();
        if new.cursor.hide_after != old.cursor.hide_after {
            self.cursor_woke();
        }

        let keyboard = self.meow.seat.get_keyboard().expect("seat has a keyboard");
        let (kb_old, kb) = (&old.input.keyboard, &new.input.keyboard);
        if (
            &kb_old.layout,
            &kb_old.variant,
            &kb_old.model,
            &kb_old.rules,
            &kb_old.options,
        ) != (&kb.layout, &kb.variant, &kb.model, &kb.rules, &kb.options)
        {
            let xkb = smithay::input::keyboard::XkbConfig {
                rules: &kb.rules,
                model: &kb.model,
                layout: &kb.layout,
                variant: &kb.variant,
                options: (!kb.options.is_empty()).then(|| kb.options.clone()),
            };
            if let Err(err) = keyboard.set_xkb_config(self, xkb) {
                warn!("invalid keyboard layout settings: {err}");
            }
        }
        keyboard.change_repeat_info(kb.repeat_rate as i32, kb.repeat_delay as i32);

        self.meow.binds = crate::input::binds::BindTable::compile(&new, self.meow.nested);
        if old.cursor != new.cursor {
            self.meow.cursor = crate::cursor::CursorManager::new(&new.cursor);
        }
        self.meow
            .layout
            .set_options(crate::layout::Options::from_config(&new));
        self.layout_changed();
        // Runtime output changes (wlr-randr, `meowm msg output`) last until
        // the config is reloaded.
        self.meow.output_overrides.clear();
        self.meow.output_management.dirty = true;
        crate::backend::config_changed(self);
        self.apply_idle_config();
        self.apply_night_light_config(old.night_light != self.meow.config.night_light);
        self.apply_shell_config();
    }
}

trait DetailWithPath {
    fn detail_with_path(&self) -> String;
}

impl DetailWithPath for ConfigError {
    fn detail_with_path(&self) -> String {
        match &self.path {
            Some(p) => format!("{}\n{}", p.display(), self.detail),
            None => self.detail.clone(),
        }
    }
}
