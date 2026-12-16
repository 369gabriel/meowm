//! Small copies of pictures (the settings' wallpaper picker), made on worker
//! threads and kept in `~/.cache/meowm/thumbnails`, so a folder shows at
//! once the second time.

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
};

use meowm_ui::Image;
use tracing::{debug, warn};

use super::{Update, Updates};

/// The longest side of a thumbnail, in pixels (sharp at twice the size it
/// is shown at).
const SIZE: u32 = 400;
const WORKERS: usize = 3;

#[derive(Default)]
struct Queue {
    paths: Mutex<VecDeque<PathBuf>>,
    ready: Condvar,
}

/// Where the requests go.
#[derive(Clone)]
pub struct Thumbnails(Arc<Queue>);

impl Thumbnails {
    pub fn start(updates: Updates) -> Self {
        let queue = Arc::new(Queue::default());
        for i in 0..WORKERS {
            let queue = queue.clone();
            let updates = updates.clone();
            let spawned = thread::Builder::new()
                .name(format!("thumbnails-{i}"))
                .spawn(move || work(&queue, &updates));
            if let Err(err) = spawned {
                warn!("cannot start a thumbnail thread: {err}");
            }
        }
        Self(queue)
    }

    /// Makes these, in order, instead of what was still waiting.
    pub fn request(&self, paths: Vec<PathBuf>) {
        let mut queue = self.0.paths.lock().unwrap_or_else(|e| e.into_inner());
        *queue = paths.into();
        self.0.ready.notify_all();
    }
}

fn work(queue: &Queue, updates: &Updates) {
    loop {
        let path = {
            let mut paths = queue.paths.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(p) = paths.pop_front() {
                    break p;
                }
                paths = queue.ready.wait(paths).unwrap_or_else(|e| e.into_inner());
            }
        };
        let image = thumbnail(&path);
        updates.send(Update::Thumbnail(path, image));
    }
}

/// The cached copy if it's still the same file, else a new one.
fn thumbnail(path: &Path) -> Option<Image> {
    let meta = std::fs::metadata(path).ok()?;
    let cache = cache_dir().map(|dir| {
        let mut h = DefaultHasher::new();
        path.hash(&mut h);
        meta.len().hash(&mut h);
        meta.modified().ok().hash(&mut h);
        dir.join(format!("{:016x}.png", h.finish()))
    });
    let small = match cache.as_deref().and_then(|c| image::open(c).ok()) {
        Some(cached) => cached,
        None => {
            let full = image::ImageReader::open(path)
                .ok()?
                .with_guessed_format()
                .ok()?
                .decode()
                .map_err(|err| debug!("no thumbnail for {}: {err}", path.display()))
                .ok()?;
            let small = full.thumbnail(SIZE, SIZE);
            if let Some(c) = &cache {
                let _ = std::fs::create_dir_all(c.parent().unwrap_or(Path::new("/")));
                if let Err(err) = small.to_rgba8().save(c) {
                    debug!("cannot cache {}: {err}", c.display());
                }
            }
            small
        }
    };
    let rgba = small.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut data = rgba.into_raw();
    // tiny-skia wants premultiplied alpha.
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a < 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    Image::from_rgba(w, h, data)
}

fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("meowm").join("thumbnails"))
}
