//! Helpers for the tests: a scratch directory and a fake /proc.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gamecore-test-{}-{tag}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A process directory as /proc shows it: `<root>/<pid>/cmdline` with NUL-separated arguments.
pub fn fake_proc(root: &Path, pid: u32, argv: &[&str]) {
    let dir = root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();
    let mut cmdline = argv.join("\0").into_bytes();
    cmdline.push(0);
    fs::write(dir.join("cmdline"), cmdline).unwrap();
}

pub fn end_proc(root: &Path, pid: u32) {
    fs::remove_dir_all(root.join(pid.to_string())).unwrap();
}
