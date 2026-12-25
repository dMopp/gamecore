//! Starting and stopping MangoHud's log by having it reload its settings, for when no control
//! socket answers (under Proton/DXVK another Vulkan instance often holds it; control.rs).
//!
//! MangoHud 0.8.4 (read on 2026-11-30):
//!
//! - It reads one file of settings, the first that exists of `MANGOHUD_CONFIGFILE` alone, else
//!   `$XDG_CONFIG_HOME/MangoHud/wine-<exe>.conf` (a Wine program), `MangoHud.conf` next to the
//!   program, `$XDG_CONFIG_HOME/MangoHud/<program>.conf`, `/etc/MangoHud.conf`,
//!   `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf` (`parseConfigFile`, `enumerate_config_files` in
//!   `src/config.cpp`; the Wine name from `/proc/self/comm` or the command line,
//!   `get_wine_exe_name` in `src/file_utils.cpp`). With `MANGOHUD_CONFIG` in its environment and
//!   no `read_cfg` it reads no file at all (`parse_overlay_config`).
//! - Every Vulkan instance watches that file with inotify for `IN_MODIFY | IN_DELETE_SELF`
//!   (`start_notifier`, `src/notify.cpp`); on an event it waits 100 ms and reloads the settings,
//!   and a reload stops a running log and makes a new logger ("Stopped logging because config
//!   reloaded", `parse_overlay_config` in `src/overlay_params.cpp`). Changing the time of the
//!   file (`touch`, `IN_ATTRIB`) does nothing.
//! - With `autostart_log=N` in the settings a logger that has not started yet starts once the
//!   overlay has run N seconds (`src/overlay.cpp`); the overlay runs since the game started, so
//!   after a reload it starts at once.
//!
//! So: writing the file's own bytes over it again stops the log, the content, owner and mode
//! untouched (one `write(2)` raises `IN_MODIFY`); appending `autostart_log=1` starts it, and
//! cutting the file back to its length stops it again. The line appended is recorded first in
//! the state directory, so that a measurement that was killed is undone by the next one.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::flatpak::{self, Steam};
use super::mangohud_options;

/// The line appended to start the log; its comment says who put it there.
pub const AUTOSTART: &str =
    "autostart_log=1 # put here by gamecore measure for one measurement, taken out afterwards\n";

/// Is the log started by the settings themselves (`autostart_log` above 0)? Then a reload would
/// start it again rather than end it.
pub fn starts_by_itself(text: &str) -> bool {
    mangohud_options(text, '\n')
        .get("autostart_log")
        .is_some_and(|value| value.parse::<u64>().map_or(true, |seconds| seconds > 0))
}

/// What a process with MangoHud tells about where it reads its settings.
pub struct Process {
    /// Its environment (`MANGOHUD_*`, `XDG_CONFIG_HOME`, `HOME`, `FLATPAK_ID`).
    pub env: BTreeMap<String, String>,
    /// `/proc/PID/exe`.
    pub exe: PathBuf,
    /// `/proc/PID/comm`.
    pub comm: String,
    /// `/proc/PID/cmdline`, split at its NULs.
    pub cmdline: Vec<String>,
}

impl Process {
    pub fn read(proc: &Path, pid: u32) -> Process {
        let dir = proc.join(pid.to_string());
        Process {
            env: crate::scanner::read_environ(proc, pid)
                .into_iter()
                .filter(|(name, _)| {
                    name.starts_with("MANGOHUD")
                        || matches!(name.as_str(), "XDG_CONFIG_HOME" | "HOME" | "FLATPAK_ID")
                })
                .collect(),
            exe: fs::read_link(dir.join("exe")).unwrap_or_default(),
            comm: fs::read_to_string(dir.join("comm"))
                .unwrap_or_default()
                .trim()
                .to_string(),
            cmdline: fs::read(dir.join("cmdline"))
                .unwrap_or_default()
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect(),
        }
    }

    /// The name of the Wine program, as `get_wine_exe_name` makes it (without `.exe`).
    fn wine_name(&self) -> Option<String> {
        let exe = self.exe.to_string_lossy();
        if !exe.ends_with("wine-preloader") && !exe.ends_with("wine64-preloader") {
            return None;
        }
        let strip = |name: &str| match name.rfind('.') {
            Some(dot) => name[..dot].to_string(),
            None => name.to_string(),
        };
        if self.comm.to_lowercase().ends_with(".exe") {
            return Some(strip(&self.comm));
        }
        for arg in &self.cmdline {
            if let Some(slash) = arg.rfind(['/', '\\']).filter(|n| *n + 1 < arg.len()) {
                let base = &arg[slash + 1..];
                return Some(match base.rfind('.') {
                    Some(dot) => base[..dot].to_string(),
                    None => base.to_string(),
                });
            }
            if arg.to_lowercase().ends_with(".exe") {
                return Some(strip(arg));
            }
        }
        None
    }
}

/// The file of settings MangoHud reads in this process, on this side; or why there is none.
/// `root` is `/` (where `/etc/MangoHud.conf` is) but in tests; `home` and `config_dir` (`~/.config/MangoHud`) are this user's; `steam` maps what a game in
/// Flatpak Steam names to this side.
pub fn file_read(
    process: &Process,
    root: &Path,
    home: &Path,
    config_dir: &Path,
    steam: Option<&Steam>,
) -> Result<PathBuf, String> {
    let env = &process.env;
    if let Some(inline) = env.get("MANGOHUD_CONFIG") {
        let reads_file = mangohud_options(inline, ',')
            .get("read_cfg")
            .is_some_and(|value| value != "0");
        if !reads_file {
            return Err(
                "the game gets MangoHud's settings from MANGOHUD_CONFIG, so MangoHud reads and \
                 watches no file"
                    .to_string(),
            );
        }
    }
    let sandboxed = steam.filter(|_| env.get("FLATPAK_ID").is_some_and(|id| id == flatpak::STEAM));
    let on_host = |path: PathBuf| match sandboxed {
        Some(steam) => steam.on_host(&path, home),
        None => path,
    };
    if let Some(file) = env.get("MANGOHUD_CONFIGFILE") {
        let file = on_host(PathBuf::from(file));
        return if file.is_file() {
            Ok(file)
        } else {
            Err(format!(
                "{}: no such file (MANGOHUD_CONFIGFILE)",
                file.display()
            ))
        };
    }
    // the folder MangoHud looks in, on this side
    let dir = match sandboxed {
        Some(steam) => steam.config_dir(config_dir),
        None => match env.get("XDG_CONFIG_HOME") {
            Some(config) => PathBuf::from(config).join("MangoHud"),
            None => match env.get("HOME") {
                Some(home) => PathBuf::from(home).join(".config/MangoHud"),
                None => config_dir.to_path_buf(),
            },
        },
    };
    let program = process
        .exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let program_dir = process.exe.parent().map(Path::to_path_buf);
    // in the order MangoHud adds them; the last that exists wins
    let mut paths = vec![dir.join("MangoHud.conf"), root.join("etc/MangoHud.conf")];
    if let Some(program) = &program {
        paths.push(dir.join(format!("{program}.conf")));
    }
    if let Some(program_dir) = program_dir.filter(|dir| !dir.as_os_str().is_empty()) {
        paths.push(on_host(program_dir.join("MangoHud.conf")));
    }
    if let Some(wine) = process.wine_name() {
        paths.push(dir.join(format!("wine-{wine}.conf")));
    }
    paths
        .into_iter()
        .rev()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "MangoHud reads no file of settings for the game (none of them is there in {})",
                dir.display()
            )
        })
}

/// Have MangoHud reload `file` without changing it: its modification time set to the time it
/// already has. Setting the modification time alone is a modification to inotify (`IN_MODIFY`,
/// `fsnotify_change` in the kernel's `include/linux/fsnotify.h`; both times at once, as a plain
/// `touch` sets them, would be `IN_ATTRIB`, which MangoHud does not watch). Content, owner, mode
/// and both times stay as they are. Setting a time takes the file's owner; a file that is only
/// writable gets its own bytes written over it once more instead.
pub fn nudge(file: &Path) -> io::Result<()> {
    let modified = fs::metadata(file)?.modified()?;
    let handle = OpenOptions::new().read(true).open(file)?;
    match handle.set_times(fs::FileTimes::new().set_modified(modified)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => rewrite(file),
        Err(error) => Err(error),
    }
}

/// The file's own bytes written over it once more: a write is `IN_MODIFY`; nothing changes but
/// its modification time.
pub fn rewrite(file: &Path) -> io::Result<()> {
    let mut handle = OpenOptions::new().read(true).write(true).open(file)?;
    let mut text = Vec::new();
    handle.read_to_end(&mut text)?;
    if text.is_empty() {
        // nothing to write back: cut it to its length, a modification as well
        return handle.set_len(0);
    }
    handle.write_all_at(&text, 0)?;
    handle.sync_data()
}

/// A line appended to have MangoHud start its log, kept on record until it is taken out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appended {
    pub file: PathBuf,
    /// The length of the file before.
    pub length: u64,
    /// What was appended.
    pub line: String,
    /// Its modification time before, seconds and nanoseconds since 1970, put back with it.
    #[serde(default)]
    pub modified: Option<(u64, u32)>,
}

impl Appended {
    /// What would be appended to `file`, from its length now.
    pub fn plan(file: &Path) -> Result<Appended, String> {
        let text = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let modified = fs::metadata(file)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| (since.as_secs(), since.subsec_nanos()));
        let mut line = String::new();
        if !text.is_empty() && !text.ends_with(b"\n") {
            line.push('\n');
        }
        line.push_str(AUTOSTART);
        Ok(Appended {
            file: file.to_path_buf(),
            length: text.len() as u64,
            line,
            modified,
        })
    }

    /// Append the line; the record of it is to be written first (`keep`).
    pub fn apply(&self) -> Result<(), String> {
        let say = |error: io::Error| format!("{}: {error}", self.file.display());
        let mut handle = OpenOptions::new()
            .append(true)
            .open(&self.file)
            .map_err(say)?;
        handle
            .write_all(self.line.as_bytes())
            .and_then(|()| handle.sync_data())
            .map_err(say)
    }

    /// Take the line out again: the file is cut back to its length, if it still ends with the
    /// line (else somebody changed it, and it is left alone: false). The cut is a modification
    /// too: MangoHud reloads, and the log ends.
    pub fn undo(&self) -> Result<bool, String> {
        let say = |error: io::Error| format!("{}: {error}", self.file.display());
        let text = fs::read(&self.file).map_err(say)?;
        let ours = text.len() as u64 == self.length + self.line.len() as u64
            && text.ends_with(self.line.as_bytes());
        if ours {
            let handle = OpenOptions::new()
                .write(true)
                .open(&self.file)
                .map_err(say)?;
            handle.set_len(self.length).map_err(say)?;
            // and its time as it was; one more reload, which changes nothing
            if let Some((seconds, nanos)) = self.modified {
                let time = std::time::UNIX_EPOCH + std::time::Duration::new(seconds, nanos);
                let _ = handle.set_times(fs::FileTimes::new().set_modified(time));
            }
        }
        Ok(ours)
    }
}

/// Write down the lines about to be appended, so that a measurement that is killed is undone
/// by the next one.
pub fn keep(record: &Path, appended: &[Appended]) -> Result<(), String> {
    let say = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    if let Some(dir) = record.parent() {
        fs::create_dir_all(dir).map_err(|e| say(dir, e))?;
    }
    fs::write(
        record,
        serde_json::to_string_pretty(appended).unwrap_or_default(),
    )
    .map_err(|e| say(record, e))
}

/// The lines a measurement that was killed left behind.
pub fn left_behind(record: &Path) -> Vec<Appended> {
    fs::read_to_string(record)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Take `done` out of the record; what else is in it stays for the next measurement.
pub fn forget(record: &Path, done: &[Appended]) {
    let mut left = left_behind(record);
    left.retain(|appended| !done.contains(appended));
    if left.is_empty() || keep(record, &left).is_err() {
        let _ = fs::remove_file(record);
    }
}

/// The processes of a game that have MangoHud loaded (its library is mapped); all of them when
/// none can be told.
pub fn with_mangohud(proc: &Path, pids: &[u32]) -> Vec<u32> {
    let found: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|pid| {
            fs::read_to_string(proc.join(pid.to_string()).join("maps"))
                .is_ok_and(|maps| maps.contains("libMangoHud"))
        })
        .collect();
    if found.is_empty() {
        pids.to_vec()
    } else {
        found
    }
}

#[cfg(test)]
mod tests;
