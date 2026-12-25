//! MangoHud's configuration, as a measurement (`gamecore measure`) needs it.
//!
//! The window can set the few lines a measurement needs in `~/.config/MangoHud/MangoHud.conf`,
//! on a click of the user and after showing which lines change (docs/measuring.md). Only those
//! keys are touched; every other line of the file stays as it is. Before
//! the first change the file is copied next to itself (`MangoHud.conf.gamecore-backup`), and
//! a small record in GameCore's state directory says what was written, so that "Undo" can put
//! the file back as it was – or remove it, when GameCore created it. It runs as the user who
//! plays, in the window's own process, never as root.
//!
//! MangoHud reads one `key=value` per line; `#` begins a comment; a later line wins over an
//! earlier one (`src/overlay_params.cpp`, `parse_overlay_config`, read on 2026-11-30 at the
//! master branch, release 0.8.4). The defaults that matter: `log_interval` 0 (every frame),
//! `log_duration` 0 (no end), `toggle_logging` Shift_L+F2, `autostart_log` 0 (off), and without
//! `output_folder` the log goes to the home directory.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::flatpak::Steam;

/// The file MangoHud reads for every program without a file of its own.
pub const FILE_NAME: &str = "MangoHud.conf";
/// Appended to the name of the file for its backup.
pub const BACKUP_SUFFIX: &str = ".gamecore-backup";
/// MangoHud's key that starts and stops the log, when the file names none.
pub const DEFAULT_TOGGLE: &str = "Shift_L+F2";
/// The folder for the logs when the file names none: in the home directory, as in
/// docs/measuring.md.
pub const LOG_FOLDER: &str = "mangologs";
/// A `log_duration` this long or longer outlasts any measurement: the longest the daemon keeps
/// an override is an hour.
pub const LONG_ENOUGH: u64 = 3600;
/// MangoHud's control socket, one per process (`%p`: its process id).
pub const CONTROL: &str = "mangohud-%p";
/// The line written above the keys GameCore adds to the file.
pub const MARK: &str = "# set by GameCore for measuring (gamecore measure); the window can undo it";

/// A text with the home directory written as `~`, for people to read.
pub fn tilde(text: &str, home: &Path) -> String {
    let home = home.display().to_string();
    if home.len() < 2 {
        return text.to_string();
    }
    text.replace(&format!("{home}/"), "~/")
}

/// MangoHud's options as the file sets them: the last line of a key wins.
pub fn options(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value, _) = split(line)?;
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

/// A line's key, value and comment; None for a comment or an empty line.
fn split(line: &str) -> Option<(&str, &str, Option<&str>)> {
    let (setting, comment) = match line.split_once('#') {
        Some((setting, comment)) => (setting, Some(comment)),
        None => (line, None),
    };
    let (key, value) = setting.split_once('=').unwrap_or((setting, ""));
    let key = key.trim();
    (!key.is_empty()).then(|| (key, value.trim(), comment))
}

/// One key of the file and what the measurement needs of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub key: &'static str,
    /// What the file says now; None: the key is not in it, and MangoHud's default applies.
    pub now: Option<String>,
    pub wanted: String,
    /// Why, in a few words.
    pub why: &'static str,
}

impl Change {
    /// The change as a line of a list: `log_interval=100 → log_interval=0`.
    pub fn line(&self) -> String {
        match &self.now {
            Some(now) => format!("{}={now} \u{2192} {}={}", self.key, self.key, self.wanted),
            None => format!("{}={} (new line)", self.key, self.wanted),
        }
    }
}

/// What the file has to change for a measurement. `logs` is the folder for the logs when the
/// file names none (`Places::logs`); `autostart`: the user wants the log to start by itself.
pub fn changes(text: &str, logs: &Path, autostart: bool) -> Vec<Change> {
    let options = options(text);
    let now = |key: &str| options.get(key).cloned();
    let mut changes = Vec::new();
    // every frame in the log; another interval logs samples
    if let Some(interval) = now("log_interval").filter(|value| value.parse() != Ok(0u64)) {
        changes.push(Change {
            key: "log_interval",
            now: Some(interval),
            wanted: "0".to_string(),
            why: "log every frame, not samples",
        });
    }
    // a log that stops by itself stops the measurement
    if let Some(duration) = now("log_duration").filter(|value| {
        value
            .parse::<u64>()
            .map_or(true, |seconds| seconds != 0 && seconds < LONG_ENOUGH)
    }) {
        changes.push(Change {
            key: "log_duration",
            now: Some(duration),
            wanted: "0".to_string(),
            why: "do not end the log before the measurement",
        });
    }
    if now("output_folder").is_none_or(|folder| folder.is_empty()) {
        changes.push(Change {
            key: "output_folder",
            now: now("output_folder"),
            wanted: logs.display().to_string(),
            why: "a folder of their own for the logs, instead of the home directory",
        });
    }
    // MangoHud's control socket: gamecore measure starts and stops the log through it
    // (src/measure/control.rs of the daemon)
    if now("control").is_none_or(|value| value.is_empty()) {
        changes.push(Change {
            key: "control",
            now: now("control"),
            wanted: CONTROL.to_string(),
            why: "lets gamecore measure start and stop the log itself, without a key; where \
                  MangoHud does not answer on it (often under Proton/DXVK), gamecore measure has \
                  it reload its settings instead",
        });
    }
    if autostart
        && now("autostart_log").is_none_or(|value| value.parse::<u64>().is_ok_and(|s| s == 0))
    {
        changes.push(Change {
            key: "autostart_log",
            now: now("autostart_log"),
            wanted: "1".to_string(),
            why: "start the log a second after the game starts, without a key",
        });
    }
    changes
}

/// The folder MangoHud writes its logs to with this text, `~` resolved; the home directory
/// when none is set.
pub fn log_folder(text: &str, home: &Path) -> PathBuf {
    match options(text).get("output_folder").filter(|f| !f.is_empty()) {
        Some(folder) => match folder.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(folder),
        },
        None => home.to_path_buf(),
    }
}

/// The key that starts and stops MangoHud's log with this text.
pub fn toggle_key(text: &str) -> String {
    options(text)
        .get("toggle_logging")
        .filter(|key| !key.is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_TOGGLE.to_string())
}

/// The text with the changes made: a line of a changed key gets the new value (its comment
/// stays), a key that is not there yet is added at the end below a line that says who added
/// it. Every other line stays as it was, blank lines and comments too.
pub fn apply(text: &str, changes: &[Change]) -> String {
    let mut found = vec![false; changes.len()];
    let mut out = String::with_capacity(text.len() + 160);
    for line in text.split_inclusive('\n') {
        let (body, end) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        let changed = split(body).and_then(|(key, _, comment)| {
            let at = changes.iter().position(|change| change.key == key)?;
            found[at] = true;
            let change = &changes[at];
            Some(match comment {
                Some(comment) => format!("{}={} #{comment}", change.key, change.wanted),
                None => format!("{}={}", change.key, change.wanted),
            })
        });
        match changed {
            Some(new) => {
                out.push_str(&new);
                out.push_str(end);
            }
            None => out.push_str(line),
        }
    }
    let added: Vec<&Change> = changes
        .iter()
        .zip(&found)
        .filter(|(_, found)| !**found)
        .map(|(change, _)| change)
        .collect();
    if !added.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(MARK);
        out.push('\n');
        for change in added {
            out.push_str(&format!("{}={}\n", change.key, change.wanted));
        }
    }
    out
}

/// Which of MangoHud's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// `~/.config/MangoHud/MangoHud.conf`, for games on this system – and for Flatpak Steam
    /// too when it shares that folder (`flatpak::Steam::shares_config`).
    Host,
    /// `~/.var/app/com.valvesoftware.Steam/config/MangoHud/MangoHud.conf`, Flatpak Steam's
    /// own.
    FlatpakSteam,
}

/// Where things are for one of the files, for one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub target: Target,
    pub home: PathBuf,
    /// `~/.config/MangoHud` (`$XDG_CONFIG_HOME/MangoHud`), or Flatpak Steam's.
    pub dir: PathBuf,
    /// The record of the last set-up, in GameCore's state directory.
    pub record: PathBuf,
    /// The folder for the logs when the file names none: `~/mangologs`, for Flatpak Steam's
    /// own file `~/.var/app/com.valvesoftware.Steam/mangologs` (the same path inside it).
    pub logs: PathBuf,
    /// Flatpak Steam reads this file: a folder it names is created where the sandbox's
    /// writes land as well (`flatpak::Steam::on_host`).
    pub sandbox: Option<Steam>,
}

/// The places of both files, as the environment says: `HOME`, `XDG_CONFIG_HOME`,
/// `XDG_STATE_HOME`; Flatpak Steam's only when it is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Both {
    pub host: Places,
    pub flatpak: Option<Places>,
    pub steam: Option<Steam>,
}

impl Both {
    pub fn of_environment() -> Option<Both> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = PathBuf::from(var("HOME")?);
        let config = var("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
        let state = var("XDG_STATE_HOME").map_or_else(|| home.join(".local/state"), PathBuf::from);
        let steam = crate::flatpak::find(Path::new("/"), &home);
        Some(Both::new(&home, &config, &state, steam))
    }

    pub fn new(home: &Path, config: &Path, state: &Path, steam: Option<Steam>) -> Both {
        let mut host = Places::new(home, config, state);
        host.sandbox = steam.clone().filter(|steam| steam.shares_config);
        Both {
            host,
            flatpak: steam.as_ref().map(|steam| Places {
                target: Target::FlatpakSteam,
                home: home.to_path_buf(),
                dir: steam.own_config_dir(),
                record: state.join("gamecore/mangohud-setup-flatpak-steam.json"),
                logs: steam.app_dir.join(LOG_FOLDER),
                sandbox: Some(steam.clone()),
            }),
            steam,
        }
    }

    pub fn of(&self, target: Target) -> Option<&Places> {
        match target {
            Target::Host => Some(&self.host),
            Target::FlatpakSteam => self.flatpak.as_ref(),
        }
    }
}

impl Places {
    /// The host's file alone, without Flatpak Steam.
    pub fn new(home: &Path, config: &Path, state: &Path) -> Places {
        Places {
            target: Target::Host,
            home: home.to_path_buf(),
            dir: config.join("MangoHud"),
            record: state.join("gamecore/mangohud-setup.json"),
            logs: home.join(LOG_FOLDER),
            sandbox: None,
        }
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    pub fn backup(&self) -> PathBuf {
        self.dir.join(format!("{FILE_NAME}{BACKUP_SUFFIX}"))
    }
}

/// What the window wrote, kept for "Undo".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The file that was changed.
    pub file: PathBuf,
    /// Its copy from before the first change; None: GameCore created the file.
    pub backup: Option<PathBuf>,
    /// The text GameCore wrote last, to tell whether somebody changed the file since.
    pub written: String,
    /// Unix time of the first change.
    pub since: u64,
    /// GameCore created the folder of the file; Undo removes it again when it is empty
    /// (Flatpak Steam reads a shared `~/.config/MangoHud` instead of its own as long as it
    /// is there).
    #[serde(default)]
    pub created_dir: bool,
    /// Somebody else changed the file between two set-ups: `written` holds that change too.
    #[serde(default)]
    pub changed_between: bool,
}

/// MangoHud's configuration of this user as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub file: PathBuf,
    /// The text of the file; None: there is none.
    pub text: Option<String>,
    /// Why the window must not write the file, if it must not: a link (Home Manager and
    /// dotfile managers link it into place), a file that cannot be read, running as root.
    pub refused: Option<String>,
    /// The other files in the folder: MangoHud takes `<program>.conf` (for Wine and Proton
    /// `wine-<program>.conf`) instead of MangoHud.conf for that program.
    pub others: Vec<String>,
    /// The set-up that can be undone.
    pub record: Option<Record>,
    /// The record could not be read.
    pub record_error: Option<String>,
    pub home: PathBuf,
}

impl Found {
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }
}

fn is_root() -> bool {
    // SAFETY: geteuid(2) cannot fail and touches no memory.
    unsafe { libc::geteuid() == 0 }
}

/// Look at the file, the folder and the record. Only reads.
pub fn find(places: &Places) -> Found {
    let file = places.file();
    let mut found = Found {
        file: file.clone(),
        home: places.home.clone(),
        ..Found::default()
    };
    match fs::symlink_metadata(&file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            found.refused = Some(format!(
                "{} is a link (Home Manager or a dotfile manager put it there): change MangoHud's \
                 settings where it comes from",
                file.display()
            ));
            found.text = fs::read_to_string(&file).ok();
        }
        Ok(_) => match fs::read_to_string(&file) {
            Ok(text) => found.text = Some(text),
            Err(error) => found.refused = Some(format!("{}: {error}", file.display())),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => found.refused = Some(format!("{}: {error}", file.display())),
    }
    if found.refused.is_none() && is_root() {
        found.refused = Some(
            "the window runs as root; MangoHud's settings belong to the user who plays, so \
             open it as that user"
                .to_string(),
        );
    }
    let mut others: Vec<String> = fs::read_dir(&places.dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".conf") && name != FILE_NAME)
        .collect();
    others.sort();
    found.others = others;
    match fs::read_to_string(&places.record) {
        Ok(text) => match serde_json::from_str::<Record>(&text) {
            Ok(record) => found.record = Some(record),
            Err(error) => {
                found.record_error = Some(format!("{}: {error}", places.record.display()))
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => found.record_error = Some(format!("{}: {error}", places.record.display())),
    }
    found
}

/// Write `text` to `path` by way of a file next to it, so that nobody reads half of it.
fn write_whole(path: &Path, text: &str, mode: Option<u32>) -> io::Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.gamecore-tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    if let Some(mode) = mode {
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    }
    fs::rename(&tmp, path)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// What `set_up` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// The backup made now; None when there was no file, or a backup of the first set-up is
    /// kept.
    pub backup: Option<PathBuf>,
    /// The log folders created now: the one the file names, and where Flatpak Steam's writes
    /// to it land, if it reads the file.
    pub created: Vec<PathBuf>,
}

/// Make the changes: back the file up the first time, write it with the changes, create the log
/// folder the file names, and keep the record for "Undo". `expected` is the text the changes
/// were shown for; a file that changed meanwhile is not written.
pub fn set_up(places: &Places, expected: Option<&str>, changes: &[Change]) -> Result<Done, String> {
    let found = find(places);
    if let Some(refused) = found.refused {
        return Err(refused);
    }
    if found.text.as_deref() != expected {
        return Err(format!(
            "{} changed after its lines were shown; look at them again",
            found.file.display()
        ));
    }
    let say = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    let text = found.text();
    let new = apply(text, changes);
    let changed = found
        .record
        .as_ref()
        .is_some_and(|record| record.written != text);
    let created_dir = !places.dir.is_dir();
    fs::create_dir_all(&places.dir).map_err(|e| say(&places.dir, e))?;
    let file = places.file();
    let mode = fs::metadata(&file)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o7777);

    // The backup is of the file as it was before GameCore first changed it; a second set-up
    // keeps it.
    let mut done = Done {
        backup: None,
        created: Vec::new(),
    };
    let record = match found.record {
        Some(mut record) if record.file == file => {
            record.changed_between |= changed;
            record.written = new.clone();
            record
        }
        _ => {
            let backup = places.backup();
            if found.text.is_some() {
                if backup.exists() {
                    return Err(format!(
                        "{} is there already, and GameCore has no record of making it; move it \
                         away first, so that nothing is overwritten",
                        backup.display()
                    ));
                }
                fs::copy(&file, &backup).map_err(|e| say(&backup, e))?;
                done.backup = Some(backup.clone());
            }
            Record {
                file: file.clone(),
                backup: found.text.is_some().then_some(backup),
                written: new.clone(),
                since: now(),
                created_dir,
                changed_between: false,
            }
        }
    };
    if let Some(dir) = places.record.parent() {
        fs::create_dir_all(dir).map_err(|e| say(dir, e))?;
    }
    let json = serde_json::to_string_pretty(&record).unwrap_or_default();
    write_whole(&places.record, &json, None).map_err(|e| say(&places.record, e))?;
    write_whole(&file, &new, mode).map_err(|e| say(&file, e))?;

    let folder = log_folder(&new, &places.home);
    let mut folders = vec![folder.clone()];
    if let Some(steam) = &places.sandbox {
        folders.push(steam.on_host(&folder, &places.home));
    }
    folders.dedup();
    for folder in folders {
        if !folder.is_dir() {
            fs::create_dir_all(&folder).map_err(|e| say(&folder, e))?;
            done.created.push(folder);
        }
    }
    Ok(done)
}

/// What "Undo" would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoPlan {
    pub file: PathBuf,
    /// The backup put back; None: the file goes, GameCore created it.
    pub restore: Option<PathBuf>,
    /// The file was changed after GameCore wrote it (by hand, by MangoJuice): undoing loses
    /// that change too.
    pub changed_since: bool,
}

pub fn undo_plan(places: &Places) -> Option<UndoPlan> {
    let found = find(places);
    let record = found.record?;
    Some(UndoPlan {
        changed_since: record.changed_between
            || found.text.as_deref() != Some(record.written.as_str()),
        file: record.file,
        restore: record.backup,
    })
}

/// Put the file back as it was before GameCore first changed it, or remove it when GameCore
/// created it; then forget the record. The log folder stays: it may hold logs by now.
pub fn undo(places: &Places) -> Result<UndoPlan, String> {
    if is_root() {
        return Err("the window runs as root; open it as the user who plays".to_string());
    }
    let plan = undo_plan(places).ok_or("there is nothing to undo")?;
    let created_dir = find(places).record.is_some_and(|record| record.created_dir);
    let say = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    if fs::symlink_metadata(&plan.file).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!(
            "{} is a link now; GameCore does not replace it",
            plan.file.display()
        ));
    }
    match &plan.restore {
        Some(backup) => fs::rename(backup, &plan.file).map_err(|e| say(backup, e))?,
        None => match fs::remove_file(&plan.file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(say(&plan.file, error)),
        },
    }
    match fs::remove_file(&places.record) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(say(&places.record, error)),
    }
    if created_dir {
        // only when nothing else is in it; fails harmlessly otherwise
        let _ = fs::remove_dir(&places.dir);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> (Dir, Places) {
        let root =
            std::env::temp_dir().join(format!("gamecore-mangohud-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let places = Places::new(
            &root.join("home"),
            &root.join("home/.config"),
            &root.join("home/.local/state"),
        );
        (Dir(root), places)
    }

    const MINE: &str = "\
# my overlay
fps
frametime=0
log_interval=100 # every 100 ms
position=top-right

toggle_logging=Shift_L+F2
log_duration=60";

    #[test]
    fn the_defaults_need_only_a_folder_and_the_control_socket() {
        let home = Path::new("/home/alice");
        let changes = changes("", &home.join(LOG_FOLDER), false);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[1].line(), "control=mangohud-%p (new line)");
        assert_eq!(changes[0].key, "output_folder");
        assert_eq!(changes[0].wanted, "/home/alice/mangologs");
        assert_eq!(
            changes[0].line(),
            "output_folder=/home/alice/mangologs (new line)"
        );
        // nothing more is needed once a folder and a socket are set; any socket of the user's
        assert!(super::changes(
            "output_folder=/tmp/logs\nlog_interval=0\ncontrol=mine",
            home,
            false
        )
        .is_empty());
        // the log starts by itself only when asked for
        let auto = super::changes("output_folder=/tmp/logs\ncontrol=mine", home, true);
        assert_eq!(auto.len(), 1);
        assert_eq!(auto[0].line(), "autostart_log=1 (new line)");
        assert!(
            super::changes("output_folder=/x\nautostart_log=5\ncontrol=x", home, true).is_empty()
        );
    }

    #[test]
    fn only_what_stands_in_the_way_of_a_measurement_changes() {
        let changes = changes(MINE, Path::new("/home/alice/mangologs"), false);
        let lines: Vec<String> = changes.iter().map(Change::line).collect();
        assert_eq!(
            lines,
            [
                "log_interval=100 \u{2192} log_interval=0",
                "log_duration=60 \u{2192} log_duration=0",
                "output_folder=/home/alice/mangologs (new line)",
                "control=mangohud-%p (new line)",
            ]
        );
        // a log of more than an hour outlasts every measurement
        assert!(super::changes(
            "output_folder=/x\nlog_duration=7200\ncontrol=x",
            Path::new("/h"),
            false
        )
        .is_empty());
    }

    #[test]
    fn the_other_lines_stay_as_they_were() {
        let changes = changes(MINE, Path::new("/home/alice/mangologs"), false);
        let new = apply(MINE, &changes);
        assert_eq!(
            new,
            "\
# my overlay
fps
frametime=0
log_interval=0 # every 100 ms
position=top-right

toggle_logging=Shift_L+F2
log_duration=0
# set by GameCore for measuring (gamecore measure); the window can undo it
output_folder=/home/alice/mangologs
control=mangohud-%p
"
        );
        // applied once more, nothing is left to change
        assert!(super::changes(&new, Path::new("/home/alice/mangologs"), false).is_empty());
        assert_eq!(
            log_folder(&new, Path::new("/home/alice")),
            Path::new("/home/alice/mangologs")
        );
        assert_eq!(toggle_key(&new), "Shift_L+F2");
        assert_eq!(toggle_key("toggle_logging=F10"), "F10");
        assert_eq!(
            log_folder("output_folder=~/logs", Path::new("/h")),
            Path::new("/h/logs")
        );
        assert_eq!(log_folder("", Path::new("/h")), Path::new("/h"));
    }

    #[test]
    fn a_key_written_twice_is_changed_in_both_lines() {
        let changes = vec![Change {
            key: "log_interval",
            now: Some("50".into()),
            wanted: "0".into(),
            why: "",
        }];
        assert_eq!(
            apply("log_interval=100\nfps\nlog_interval=50\n", &changes),
            "log_interval=0\nfps\nlog_interval=0\n"
        );
        // a commented-out key is a comment
        assert_eq!(
            options("#log_interval=100\n# output_folder=/x"),
            BTreeMap::new()
        );
    }

    #[test]
    fn set_up_backs_up_changes_and_undo_puts_back() {
        let (_dir, places) = dir("undo");
        fs::create_dir_all(&places.dir).unwrap();
        fs::write(places.file(), MINE).unwrap();
        fs::write(places.dir.join("wine-wow.conf"), "fps\n").unwrap();
        fs::set_permissions(places.file(), fs::Permissions::from_mode(0o640)).unwrap();

        let found = find(&places);
        assert_eq!(found.text.as_deref(), Some(MINE));
        assert_eq!(found.others, ["wine-wow.conf"]);
        assert!(found.record.is_none() && found.refused.is_none());
        let wanted = changes(found.text(), &places.logs, false);
        let done = set_up(&places, found.text.as_deref(), &wanted).unwrap();

        // the backup is the file as it was, the file has the lines, the folder is there
        assert_eq!(done.backup.as_deref(), Some(places.backup().as_path()));
        assert_eq!(fs::read_to_string(places.backup()).unwrap(), MINE);
        let written = fs::read_to_string(places.file()).unwrap();
        assert_eq!(written, apply(MINE, &wanted));
        assert!(
            written.contains("position=top-right\n") && written.contains("# my overlay\nfps\n")
        );
        let mode = fs::metadata(places.file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "the file keeps its permissions");
        assert_eq!(done.created, [places.home.join(LOG_FOLDER)]);
        assert!(places.home.join(LOG_FOLDER).is_dir());
        assert_eq!(
            fs::read_to_string(places.dir.join("wine-wow.conf")).unwrap(),
            "fps\n"
        );

        // a second set-up keeps the first backup
        let found = find(&places);
        let record = found.record.clone().unwrap();
        assert_eq!(record.written, written);
        let more = changes(found.text(), &places.logs, true);
        assert_eq!(more.len(), 1);
        let again = set_up(&places, found.text.as_deref(), &more).unwrap();
        assert_eq!(again.backup, None);
        assert_eq!(fs::read_to_string(places.backup()).unwrap(), MINE);

        // undo puts the file back as it was before the first change
        let plan = undo_plan(&places).unwrap();
        assert!(!plan.changed_since);
        assert_eq!(plan.restore.as_deref(), Some(places.backup().as_path()));
        undo(&places).unwrap();
        assert_eq!(fs::read_to_string(places.file()).unwrap(), MINE);
        assert!(!places.backup().exists());
        assert!(find(&places).record.is_none());
        assert!(undo(&places).is_err(), "nothing left to undo");
        // the logs stay
        assert!(places.home.join(LOG_FOLDER).is_dir());
    }

    #[test]
    fn a_change_by_hand_between_two_set_ups_is_named_before_undo() {
        let (_dir, places) = dir("between");
        set_up(&places, None, &changes("", &places.logs, false)).unwrap();
        assert!(!undo_plan(&places).unwrap().changed_since);
        let mine = format!("{}fps\n", find(&places).text());
        fs::write(places.file(), &mine).unwrap();
        let more = changes(&mine, &places.logs, true);
        set_up(&places, Some(&mine), &more).unwrap();
        assert!(undo_plan(&places).unwrap().changed_since);
        // a third one, with nothing changed before it, does not forget that
        let text = find(&places).text.unwrap();
        set_up(&places, Some(&text), &[]).unwrap();
        assert!(undo_plan(&places).unwrap().changed_since);
    }

    #[test]
    fn a_file_gamecore_created_is_removed_by_undo() {
        let (_dir, places) = dir("created");
        let found = find(&places);
        assert_eq!(found.text, None);
        let wanted = changes(found.text(), &places.logs, false);
        let done = set_up(&places, None, &wanted).unwrap();
        assert_eq!(done.backup, None);
        assert_eq!(
            fs::read_to_string(places.file()).unwrap(),
            format!(
                "{MARK}\noutput_folder={}\ncontrol=mangohud-%p\n",
                places.home.join(LOG_FOLDER).display()
            )
        );
        let plan = undo_plan(&places).unwrap();
        assert_eq!(plan.restore, None);
        // changed by hand after GameCore wrote it: undo says so before it removes the file
        fs::write(places.file(), "fps\n").unwrap();
        assert!(undo_plan(&places).unwrap().changed_since);
        undo(&places).unwrap();
        assert!(!places.file().exists());
    }

    #[test]
    fn nothing_is_written_over_a_change_made_meanwhile_or_through_a_link() {
        let (_dir, places) = dir("refused");
        fs::create_dir_all(&places.dir).unwrap();
        fs::write(places.file(), "fps\n").unwrap();
        let wanted = changes("fps\n", &places.logs, false);
        // shown for one text, the file has another by now
        fs::write(places.file(), "fps\nlog_interval=5\n").unwrap();
        assert!(set_up(&places, Some("fps\n"), &wanted)
            .unwrap_err()
            .contains("changed after its lines were shown"));
        assert_eq!(
            fs::read_to_string(places.file()).unwrap(),
            "fps\nlog_interval=5\n"
        );
        assert!(!places.backup().exists());

        // a backup nobody recorded is not overwritten
        fs::write(places.backup(), "old\n").unwrap();
        let text = fs::read_to_string(places.file()).unwrap();
        assert!(set_up(&places, Some(&text), &wanted)
            .unwrap_err()
            .contains("is there already"));
        assert_eq!(fs::read_to_string(places.backup()).unwrap(), "old\n");
        fs::remove_file(places.backup()).unwrap();

        // a link, as Home Manager makes it, is left alone
        let target = places.home.join("managed.conf");
        fs::write(&target, "fps\n").unwrap();
        fs::remove_file(places.file()).unwrap();
        std::os::unix::fs::symlink(&target, places.file()).unwrap();
        let found = find(&places);
        assert!(found.refused.as_deref().unwrap().contains("is a link"));
        assert!(set_up(&places, Some("fps\n"), &wanted).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "fps\n");
    }

    #[test]
    fn with_steam_as_a_flatpak_each_file_gets_its_folder_where_the_game_writes() {
        let (_dir, places) = dir("flatpak");
        let home = places.home.clone();
        let steam = Steam {
            user: false,
            extension: None,
            shares_config: true,
            persists_home: true,
            app_dir: home.join(".var/app/com.valvesoftware.Steam"),
        };
        let state = places
            .record
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let config = places.dir.parent().unwrap().to_path_buf();
        let both = Both::new(&home, &config, &state, Some(steam.clone()));
        assert_eq!(both.host.sandbox.as_ref(), Some(&steam));
        assert_eq!(both.of(Target::Host), Some(&both.host));

        // the host's file, which Flatpak Steam gets as well: the folder there too
        let host = &both.host;
        let wanted = changes("", &host.logs, false);
        let done = set_up(host, None, &wanted).unwrap();
        assert_eq!(
            done.created,
            [home.join(LOG_FOLDER), steam.app_dir.join(LOG_FOLDER)]
        );
        // undo takes the folder GameCore made away again, or Flatpak Steam would go on
        // reading an empty one instead of its own
        undo(host).unwrap();
        assert!(!host.dir.exists());

        // Flatpak Steam's own file: a folder by a path that is the same inside and out
        let own = both.flatpak.as_ref().unwrap();
        assert_eq!(own.dir, steam.app_dir.join("config/MangoHud"));
        let wanted = changes("", &own.logs, false);
        assert_eq!(
            wanted[0].wanted,
            steam.app_dir.join(LOG_FOLDER).display().to_string()
        );
        let done = set_up(own, None, &wanted).unwrap();
        assert!(own.file().is_file());
        assert!(
            done.created.is_empty(),
            "made with the host's already: {:?}",
            done.created
        );
        assert!(find(own).record.is_some());
        assert!(find(host).record.is_none(), "each file has its own record");
        undo(own).unwrap();
        assert!(!own.file().exists());
        // a folder it had before stays
        assert!(steam.app_dir.join(LOG_FOLDER).is_dir());
    }
}
