//! Reload loaded files when they change on disk.
//!
//! Parent directories are watched rather than files: Aseprite and most image editors save by
//! writing a temporary file and renaming it over the original, which would orphan a watch on
//! the file itself. Events are debounced so a save that touches the file several times
//! reloads once, after the writer has finished.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

const DEBOUNCE: Duration = Duration::from_millis(120);

pub struct FileWatcher {
    watcher: Option<RecommendedWatcher>,
    dirs: HashMap<PathBuf, usize>,
    files: HashSet<PathBuf>,
    pending: Arc<Mutex<HashMap<PathBuf, Instant>>>,
    pub error: Option<String>,
}

impl FileWatcher {
    pub fn new(wake: impl Fn(Duration) + Send + 'static) -> Self {
        let pending: Arc<Mutex<HashMap<PathBuf, Instant>>> = Arc::default();
        let sink = pending.clone();
        let result = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if event.kind.is_access() {
                return;
            }
            let mut pending = sink.lock().unwrap();
            for path in event.paths {
                pending.insert(normalize(&path), Instant::now());
            }
            drop(pending);
            wake(DEBOUNCE + Duration::from_millis(10));
        });
        let (watcher, error) = match result {
            Ok(w) => (Some(w), None),
            Err(e) => (None, Some(e.to_string())),
        };
        Self {
            watcher,
            dirs: HashMap::new(),
            files: HashSet::new(),
            pending,
            error,
        }
    }

    pub fn is_available(&self) -> bool {
        self.watcher.is_some()
    }

    pub fn watch(&mut self, file: &Path) {
        let file = normalize(file);
        if !self.files.insert(file.clone()) {
            return;
        }
        let Some(dir) = file.parent().map(Path::to_path_buf) else {
            return;
        };
        let count = self.dirs.entry(dir.clone()).or_insert(0);
        *count += 1;
        if *count == 1
            && let Some(w) = &mut self.watcher
            && let Err(e) = w.watch(&dir, RecursiveMode::NonRecursive)
        {
            self.error = Some(e.to_string());
        }
    }

    pub fn unwatch(&mut self, file: &Path) {
        let file = normalize(file);
        if !self.files.remove(&file) {
            return;
        }
        let Some(dir) = file.parent().map(Path::to_path_buf) else {
            return;
        };
        if let Some(count) = self.dirs.get_mut(&dir) {
            *count -= 1;
            if *count == 0 {
                self.dirs.remove(&dir);
                if let Some(w) = &mut self.watcher {
                    let _ = w.unwatch(&dir);
                }
            }
        }
    }

    /// Watched files whose last change is older than the debounce window.
    pub fn take_changed(&mut self) -> Vec<PathBuf> {
        let mut pending = self.pending.lock().unwrap();
        let now = Instant::now();
        let ready: Vec<PathBuf> = pending
            .iter()
            .filter(|(_, t)| now.duration_since(**t) >= DEBOUNCE)
            .map(|(p, _)| p.clone())
            .collect();
        for p in &ready {
            pending.remove(p);
        }
        ready
            .into_iter()
            .filter(|p| self.files.contains(p))
            .collect()
    }

    /// Whether events are still settling (caller should poll again soon).
    pub fn has_pending(&self) -> bool {
        !self.pending.lock().unwrap().is_empty()
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
        && let Ok(dir) = dir.canonicalize()
    {
        return dir.join(name);
    }
    path.to_path_buf()
}
