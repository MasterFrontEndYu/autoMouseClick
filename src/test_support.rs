//! Shared helpers for tests that need isolated temporary files or common fixtures.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::KeyCombo;

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

/// An isolated temporary directory that is removed when the guard is dropped.
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(label: &str) -> Self {
        let sequence = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "autoMouseClick-{label}-{}-{elapsed}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test temporary directory");
        Self { path }
    }

    pub(crate) fn join(&self, child: impl AsRef<Path>) -> PathBuf {
        self.path.join(child)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Builds a custom hotkey combination for tests.
pub(crate) fn combo(ctrl: bool, alt: bool, shift: bool, virtual_key: u16) -> KeyCombo {
    KeyCombo {
        ctrl,
        alt,
        shift,
        virtual_key,
    }
}
