//! The system settings GameCore changes, and the bookkeeping to put them back.
//!
//! A knob knows how to read and write one setting. The `Tuner` remembers the value a knob had
//! before the first game touched it and restores exactly that once no game wants the setting any
//! more. The remembered values also go to a state file, so a daemon that died can clean up after
//! itself on its next start. A new kind of setting (a scheduler, say) is one more `Knob`.
//!
//! The built-in settings are fixed when the `Tuner` is made. Free settings (`free.rs`) come and
//! go with the configuration: `set_free` hands the tuner the names, and it makes their knobs
//! from the names (`free_knobs`). A knob the configuration no longer names stays until the
//! value it set is back. The systemd units to pause while a game runs (`units.rs`) are free
//! settings too; their value is the state of something that runs, see `Knob::fits` and
//! `Knob::follows_drift`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::log;
use crate::profile::ScxMode;

pub trait Knob {
    /// Current value, or None when this machine does not have the setting.
    fn read(&mut self) -> Option<String>;
    /// The same, told apart: `Ok(None)` when the setting is not there, Err when nobody could say
    /// (systemd did not answer). A value to put back is kept in the second case.
    fn look(&mut self) -> Result<Option<String>, String> {
        Ok(self.read())
    }
    /// An error of the kind `TimedOut` means that the value may still come about.
    fn write(&mut self, value: &str) -> io::Result<()>;
    /// Re-apply on every scan? Cheap for files, and it survives suspend/resume resetting a value.
    fn enforce(&self) -> bool {
        true
    }
    /// A game wants this setting from now on; `end` follows when none does any more. A knob
    /// with more than one way to its setting picks the way here and keeps it in between, so
    /// that a value goes back the way it was set.
    fn begin(&mut self) {}
    fn end(&mut self) {}
    /// Can `value` be set on this machine? The error says why not. Asked before a value is
    /// written, after `begin`; a knob that takes whatever its file takes says yes.
    fn offers(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }
    /// Why the setting cannot be used on this machine whatever the value, in words; None
    /// where it can. Asked to say so before a game wants it (`gamecore hardware`, the window);
    /// `offers` says the same when a value is to be written.
    fn unavailable(&mut self) -> Option<String> {
        None
    }
    /// The file this knob writes, by a name of the same kind, where other names may lead to
    /// the same file (symbolic links below `/sys`). None: there is no other way to it.
    fn same_file(&mut self) -> Option<String> {
        None
    }
    /// The configuration lists the setting in `force_settings`: a knob that judges by a
    /// detection of its own (whether a program is installed) takes the value anyway.
    fn set_forced(&mut self, _forced: bool) {}
    /// What is written for the wish `value`, where the setting takes another value for it:
    /// that value, and why, in a few words. Asked after `offers`, for a wish only: a value
    /// put back is written as it was read.
    fn instead(&mut self, _value: &str) -> Option<(String, String)> {
        None
    }
    /// Does `current` already give what `want` asks for? For a file: the same value. A unit
    /// that does not run is as quiet as a frozen one, so nothing is to be done for it.
    fn fits(&self, current: &str, want: &str) -> bool {
        current == want
    }
    /// Is the value the state of something that changes by itself (a unit a timer starts)?
    /// Then a value that comes about while a game wants the setting, and that GameCore has to
    /// change, is the one to return to afterwards: a unit started meanwhile is continued after
    /// the game. And a value is put back only from the one GameCore set, also after a crash:
    /// a unit someone stopped by hand is not started again. A file keeps the value found
    /// before the first game as the one to return to.
    fn follows_drift(&self) -> bool {
        false
    }
    /// May the setting show another value than the one written, for the same thing (`Y` for a
    /// `1`)? Then it is read once after a write, and what it shows counts as that value.
    fn rewords(&self) -> bool {
        false
    }
}

/// A value in sysfs or procfs: one file, or the same file below several directories
/// (`<dir>/<prefix>*/<tail>`), which are then all set alike.
pub struct FileKnob {
    dir: PathBuf,
    prefix: String,
    tail: PathBuf,
}

impl FileKnob {
    pub fn file(path: impl AsRef<Path>) -> FileKnob {
        let path = path.as_ref();
        FileKnob {
            dir: path.parent().unwrap_or(Path::new("/")).to_path_buf(),
            prefix: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tail: PathBuf::new(),
        }
    }

    pub fn each(dir: impl AsRef<Path>, prefix: &str, tail: impl AsRef<Path>) -> FileKnob {
        FileKnob {
            dir: dir.as_ref().to_path_buf(),
            prefix: prefix.to_string(),
            tail: tail.as_ref().to_path_buf(),
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        if self.tail.as_os_str().is_empty() {
            let path = self.dir.join(&self.prefix);
            return if path.exists() {
                vec![path]
            } else {
                Vec::new()
            };
        }
        let mut paths: Vec<PathBuf> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&self.prefix)
            })
            .map(|entry| entry.path().join(&self.tail))
            .filter(|path| path.exists())
            .collect();
        paths.sort();
        paths
    }
}

impl Knob for FileKnob {
    fn read(&mut self) -> Option<String> {
        let path = self.paths().into_iter().next()?;
        fs::read_to_string(path)
            .ok()
            .map(|text| text.trim().to_string())
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        let paths = self.paths();
        if paths.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "setting not present on this machine",
            ));
        }
        for path in paths {
            fs::write(path, value)?;
        }
        Ok(())
    }
}

/// power-profiles-daemon: its current bus name first, the one older versions use second.
const PPD: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

/// The active profile of power-profiles-daemon, the same switch the desktop offers.
///
/// Set once when a game starts and not re-applied: whoever changes the profile by hand while
/// playing keeps their choice.
pub struct PowerProfileKnob {
    /// The program that talks to the system bus, and the arguments it always gets.
    command: Vec<String>,
    service: Option<(&'static str, &'static str)>,
}

impl Default for PowerProfileKnob {
    fn default() -> PowerProfileKnob {
        PowerProfileKnob::with_command(&["busctl", "--system"])
    }
}

impl PowerProfileKnob {
    fn with_command(command: &[&str]) -> PowerProfileKnob {
        PowerProfileKnob {
            command: command.iter().map(|part| part.to_string()).collect(),
            service: None,
        }
    }

    fn busctl(&self, args: &[&str]) -> Result<String, String> {
        ask_bus(&self.command, args, "power-profiles-daemon")
    }
}

/// How many seconds busctl waits for a service GameCore asks on the system bus.
const BUS_TIMEOUT: u32 = 5;

/// [`busctl`] for a service that answers at once (power-profiles-daemon, scx_loader): busctl
/// waits `BUS_TIMEOUT` and not its own 25 seconds, in which the daemon would do nothing else,
/// and a call that gets no answer is sent once more. Such a service is often idle and started
/// through the bus by the call, and that call is now and then lost (scx_loader: about one in
/// 40 in the system test); the second reaches the service it started. Every call that goes
/// through here may be sent twice: a property is read again, and setting the value that is
/// there changes nothing. `who`: the service, for the debug line.
fn ask_bus(command: &[String], args: &[&str], who: &str) -> Result<String, String> {
    let timeout = format!("--timeout={BUS_TIMEOUT}");
    let mut all = vec![timeout.as_str()];
    all.extend_from_slice(args);
    match busctl(command, &all) {
        Err(reason) if reason.contains("timed out") => {
            log::debug(|| format!("{who}: {reason}; asking once more"));
            busctl(command, &all)
        }
        answer => answer,
    }
}

/// Run the bus program `command` (program and the arguments it always gets) with `args`: what
/// it printed; as the error what it complained about.
fn busctl(command: &[String], args: &[&str]) -> Result<String, String> {
    let (program, always) = command.split_first().ok_or("no program to call")?;
    let output = Command::new(program)
        .args(always)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{program} cannot be started: {error}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    // busctl says on stderr why a call failed ("... Access denied"); keep it on one line
    let said = String::from_utf8_lossy(&output.stderr);
    let said: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if said.is_empty() {
        Err(format!("{program} ended with {}", output.status))
    } else {
        Err(said.join("; "))
    }
}

impl PowerProfileKnob {
    /// The profiles power-profiles-daemon offers on this machine (its property `Profiles`), in
    /// its order. None: the daemon does not answer, or not in a form this program reads.
    pub fn profiles(&mut self) -> Option<Vec<String>> {
        if self.service.is_none() {
            self.read();
        }
        let (name, path) = self.service?;
        // busctl prints: {"type":"aa{sv}","data":[{"Profile":{"type":"s","data":"balanced"},...},...]}
        let out = self
            .busctl(&["--json=short", "get-property", name, path, name, "Profiles"])
            .map_err(|reason| log::debug(|| format!("power-profiles-daemon: {reason}")))
            .ok()?;
        let answer: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
        let profiles: Vec<String> = answer
            .get("data")?
            .as_array()?
            .iter()
            .filter_map(|entry| {
                let profile = entry.get("Profile")?;
                profile.get("data").unwrap_or(profile).as_str()
            })
            .map(str::to_string)
            .collect();
        (!profiles.is_empty()).then_some(profiles)
    }
}

impl Knob for PowerProfileKnob {
    fn read(&mut self) -> Option<String> {
        let candidates: Vec<(&'static str, &'static str)> = match self.service {
            Some(service) => vec![service],
            None => PPD.to_vec(),
        };
        for (name, path) in candidates {
            // busctl prints: s "balanced"
            let value = self
                .busctl(&["get-property", name, path, name, "ActiveProfile"])
                .map_err(|reason| log::debug(|| format!("power-profiles-daemon: {reason}")))
                .ok()
                .and_then(|out| {
                    out.trim()
                        .strip_prefix("s \"")
                        .and_then(|rest| rest.strip_suffix('"'))
                        .map(str::to_string)
                });
            if value.is_some() {
                self.service = Some((name, path));
                return value;
            }
        }
        self.service = None;
        None
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        if self.service.is_none() {
            self.read();
        }
        let (name, path) = self
            .service
            .ok_or_else(|| io::Error::other("power-profiles-daemon is not reachable"))?;
        self.busctl(&[
            "set-property",
            name,
            path,
            name,
            "ActiveProfile",
            "s",
            value,
        ])
        .map(|_| ())
        .map_err(|reason| io::Error::other(format!("power-profiles-daemon: {reason}")))
    }

    fn enforce(&self) -> bool {
        false
    }

    /// Where the list of profiles cannot be had the value is tried, and a refusal shows as
    /// the error of the write.
    fn offers(&mut self, value: &str) -> Result<(), String> {
        match self.profiles() {
            Some(profiles) if !profiles.iter().any(|profile| profile == value) => Err(format!(
                "power-profiles-daemon offers only {} on this machine",
                profiles.join(", ")
            )),
            _ => Ok(()),
        }
    }
}

/// scx_loader on the system bus: name, path and interface.
const SCX_LOADER: (&str, &str, &str) = ("org.scx.Loader", "/org/scx/Loader", "org.scx.Loader");

/// The unit the bus starts scx_loader as (`SystemdService=` in its D-Bus service file).
const SCX_UNIT: &str = "scx_loader.service";

/// scx's own unit (sched-ext/scx `services/scx.service`): it runs the one scheduler that
/// `/etc/default/scx` names, and `scxcli` and `scxtui` (scx 1.1.5) change which by rewriting
/// that file and restarting the unit. GameCore switches no scheduler through it, and never
/// starts, stops or configures it (docs/sched-ext.md, "What it needs").
pub const SCX_SERVICE: &str = "scx.service";

/// scx.service as systemd has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScxService {
    /// systemd knows no such unit, or cannot be asked.
    #[default]
    Missing,
    /// Installed, and not running.
    Stopped,
    /// Running or starting: it runs a scheduler, or is about to.
    Running,
}

/// Why GameCore switches no scheduler while scx.service runs; `loader`: scx_loader is
/// installed too, so that two programs start schedulers.
pub fn scx_service_reason(loader: bool) -> String {
    if loader {
        "two programs start sched_ext schedulers here: scx.service runs one, and scx_loader is \
         installed too; GameCore switches them only through scx_loader and never against \
         scx.service"
            .to_string()
    } else {
        "schedulers are managed by scx.service (scxcli), GameCore switches them only through \
         scx_loader"
            .to_string()
    }
}

/// The PATH systemd gives a service whose unit sets none (`DEFAULT_PATH`; `/sbin` and `/bin`
/// for systems that still keep them apart).
pub const SYSTEMD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The PATH among the assignments `systemctl show --property=Environment --value` prints
/// (separated by spaces, an assignment with a space in quotes). Nothing else of them is kept.
pub fn unit_path(environment: &str) -> Option<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in environment.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => words.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    words.push(word);
    words
        .into_iter()
        .find_map(|word| word.strip_prefix("PATH=").map(str::to_string))
}

/// A value of the sched_ext setting, as the `Tuner` keeps it and the status shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScxValue {
    /// No sched_ext scheduler runs; the kernel's own scheduler does the work. Written as `none`.
    None,
    /// A scheduler in one of scx_loader's modes: `scx_lavd/gaming`.
    Mode(String, ScxMode),
    /// A scheduler someone started with arguments of their own instead of a mode, kept to
    /// start it again the same way: `scx_bpfland/["-m","all"]`.
    Args(String, Vec<String>),
}

impl std::fmt::Display for ScxValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScxValue::None => write!(f, "none"),
            ScxValue::Mode(name, mode) => write!(f, "{name}/{}", mode.key()),
            ScxValue::Args(name, args) => write!(
                f,
                "{name}/{}",
                serde_json::to_string(args).unwrap_or_default()
            ),
        }
    }
}

impl std::str::FromStr for ScxValue {
    type Err = String;

    fn from_str(text: &str) -> Result<ScxValue, String> {
        if text == "none" {
            return Ok(ScxValue::None);
        }
        let wrong = || format!("'{text}' is not a sched_ext value");
        let (name, rest) = text.split_once('/').ok_or_else(wrong)?;
        if name.is_empty() {
            return Err(wrong());
        }
        if rest.starts_with('[') {
            let args: Vec<String> = serde_json::from_str(rest).map_err(|_| wrong())?;
            return Ok(ScxValue::Args(name.to_string(), args));
        }
        let mode = rest.parse().map_err(|_| wrong())?;
        Ok(ScxValue::Mode(name.to_string(), mode))
    }
}

/// Why the sched_ext setting is not there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScxMissing {
    /// The kernel has no sched_ext (`/sys/kernel/sched_ext` is missing).
    Kernel,
    /// scx_loader does not answer on the system bus; what busctl said.
    Loader(String),
}

/// What scx_loader says about itself (its properties).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScxLoader {
    /// The scheduler that runs now, as a value of the setting.
    pub current: ScxValue,
    /// `SupportedSchedulers`: the schedulers scx_loader can start, in its order.
    pub schedulers: Vec<String>,
}

/// The sched_ext scheduler, switched through scx_loader, the service that starts and stops
/// the scheduler programs (`scxctl` talks to the same service).
///
/// Set once when a game starts and not re-applied: whoever switches the scheduler by hand
/// while playing keeps their choice. The value is put back the way it was: the scheduler and
/// its mode, or the arguments it had been started with, or none.
pub struct ScxKnob {
    /// The program that talks to the system bus, and the arguments it always gets.
    command: Vec<String>,
    /// Where the kernel shows sched_ext: `/sys/kernel/sched_ext`.
    sched_ext: PathBuf,
    /// Where scx_loader looks for the scheduler programs; None: the PATH of its unit.
    path: Option<String>,
    /// `force_settings` names the setting: a scheduler is tried even where its program is
    /// not found.
    forced: bool,
    /// The program that asks systemd about scx.service and scx_loader.service, and the
    /// arguments it always gets: `systemctl`, as for the units a profile pauses.
    systemctl: Vec<String>,
}

impl Default for ScxKnob {
    fn default() -> ScxKnob {
        ScxKnob::with_command(&["busctl", "--system"], PathBuf::from("/sys"))
    }
}

impl ScxKnob {
    /// `sys`: where /sys is.
    pub fn with_command(command: &[&str], sys: PathBuf) -> ScxKnob {
        ScxKnob {
            command: command.iter().map(|part| part.to_string()).collect(),
            sched_ext: sys.join("kernel/sched_ext"),
            path: None,
            forced: false,
            systemctl: vec!["systemctl".to_string()],
        }
    }

    /// Look for the scheduler programs in `path` (directories separated by `:`).
    #[cfg(test)]
    pub fn with_path(mut self, path: String) -> ScxKnob {
        self.path = Some(path);
        self
    }

    /// Ask systemd through `program` instead of `systemctl` (tests).
    #[cfg(test)]
    pub fn with_systemctl(mut self, program: &Path) -> ScxKnob {
        self.systemctl = vec![program.display().to_string()];
        self
    }

    /// The unit `name` as systemd has it, asked the way GameCore asks about a unit a profile
    /// pauses (`systemctl show`, read only): running or not; None where systemd knows no such
    /// unit. The unit is not started: a unit the bus starts on demand stays asleep.
    fn unit_runs(&self, name: &str) -> Option<bool> {
        let command: Vec<&str> = self.systemctl.iter().map(String::as_str).collect();
        let mut unit =
            crate::units::UnitKnob::with_command(name, &command, PathBuf::from("/sys/fs/cgroup"))?;
        unit.read().map(|state| state == crate::units::RUNNING)
    }

    /// scx.service as systemd has it.
    pub fn service(&self) -> ScxService {
        match self.unit_runs(SCX_SERVICE) {
            None => ScxService::Missing,
            Some(false) => ScxService::Stopped,
            Some(true) => ScxService::Running,
        }
    }

    /// Is scx_loader installed (systemd knows its unit)? Asked without waking it.
    pub fn loader_installed(&self) -> bool {
        self.unit_runs(SCX_UNIT).is_some()
    }

    /// Does scx_loader run right now? Asked without waking it; a question on the bus would.
    pub fn loader_runs(&self) -> bool {
        self.unit_runs(SCX_UNIT) == Some(true)
    }

    /// The scheduler the kernel runs now (`/sys/kernel/sched_ext`), whoever started it; None
    /// while none is loaded or the kernel has no sched_ext.
    pub fn attached(&self) -> Option<String> {
        scx_attached(&self.sched_ext)
    }

    /// Why no scheduler is switched now, whatever the value: scx.service runs, or a scheduler
    /// runs that scx_loader did not start (by hand, or by another tool). GameCore never
    /// switches against either: the kernel runs one sched_ext scheduler at a time, and
    /// stopping one GameCore did not start is not its business. scx.service is asked first,
    /// so that scx_loader is not woken while it runs. None: GameCore may switch.
    fn refused(&mut self) -> Option<String> {
        if self.service() == ScxService::Running {
            return Some(scx_service_reason(self.loader_installed()));
        }
        let attached = self.attached()?;
        let loader = self.loader().ok()?;
        (loader.current == ScxValue::None).then(|| {
            format!(
                "{attached} is running (not started by GameCore), and not through scx_loader \
                 either (by hand, or by another tool): GameCore does not switch against it"
            )
        })
    }

    /// Where scx_loader looks for a scheduler: it starts it by name (`Command::new`), so in
    /// the PATH of its process, which is that of its unit. Read from systemd, of the unit's
    /// environment the PATH only; a unit that sets none, or none at all, has systemd's.
    fn search_path(&self) -> String {
        if let Some(path) = &self.path {
            return path.clone();
        }
        Command::new("systemctl")
            .args(["show", "--property=Environment", "--value", SCX_UNIT])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| unit_path(String::from_utf8_lossy(&output.stdout).trim()))
            .unwrap_or_else(|| SYSTEMD_PATH.to_string())
    }

    /// Of `schedulers`, those whose program scx_loader would find: an executable file of that
    /// name in a directory of its PATH. In the order given.
    pub fn installed(&mut self, schedulers: &[String]) -> Vec<String> {
        use std::os::unix::fs::PermissionsExt;
        let path = self.search_path();
        let found = |name: &String| {
            path.split(':').filter(|dir| !dir.is_empty()).any(|dir| {
                fs::metadata(Path::new(dir).join(name))
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
        };
        schedulers
            .iter()
            .filter(|name| found(name))
            .cloned()
            .collect()
    }

    /// A method of scx_loader, or of the properties interface (`interface`). The arguments
    /// come after `--`: a scheduler's own arguments begin with a dash, and busctl would take
    /// them for options of its own.
    ///
    /// Through [`ask_bus`]: a few seconds, and once more without an answer. Every call may be
    /// sent twice: a property is read again, and a switch to the scheduler that already runs,
    /// or a stop with none running, changes nothing.
    fn call(&self, interface: &str, method: &str, args: &[&str]) -> Result<String, String> {
        let (name, path, _) = SCX_LOADER;
        let mut all = vec!["--json=short", "--", "call", name, path, interface, method];
        all.extend_from_slice(args);
        ask_bus(&self.command, &all, "scx_loader")
    }

    /// Everything scx_loader says about itself, in one call.
    pub fn loader(&mut self) -> Result<ScxLoader, ScxMissing> {
        if !self.sched_ext.is_dir() {
            return Err(ScxMissing::Kernel);
        }
        let (_, _, interface) = SCX_LOADER;
        let out = self
            .call(
                "org.freedesktop.DBus.Properties",
                "GetAll",
                &["s", interface],
            )
            .map_err(ScxMissing::Loader)?;
        let unreadable = || ScxMissing::Loader(format!("unreadable answer: {}", out.trim()));
        // busctl prints: {"type":"a{sv}","data":[{"CurrentScheduler":{"type":"s","data":"unknown"},…}]}
        let answer: serde_json::Value =
            serde_json::from_str(out.trim()).map_err(|_| unreadable())?;
        let properties = answer
            .get("data")
            .and_then(|data| data.get(0))
            .ok_or_else(unreadable)?;
        let property = |name: &str| properties.get(name).and_then(|value| value.get("data"));
        let strings = |name: &str| -> Vec<String> {
            property(name)
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        };
        let current = property("CurrentScheduler")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(unreadable)?;
        let current = if current == "unknown" || current.is_empty() {
            ScxValue::None
        } else {
            let args = strings("CurrentSchedulerArgs");
            if args.is_empty() {
                let number = property("SchedulerMode")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                let mode = ScxMode::from_number(number as u32).unwrap_or(ScxMode::Auto);
                ScxValue::Mode(current.to_string(), mode)
            } else {
                ScxValue::Args(current.to_string(), args)
            }
        };
        Ok(ScxLoader {
            current,
            schedulers: strings("SupportedSchedulers"),
        })
    }

    /// The schedulers scx_loader can start (`SupportedSchedulers`). None: it does not answer.
    pub fn schedulers(&mut self) -> Option<Vec<String>> {
        self.loader().ok().map(|loader| loader.schedulers)
    }

    /// The modes scx_loader has arguments of its own for with `scheduler` (`SchedulerModes`);
    /// in the others it runs the scheduler with the scheduler's own defaults, as in auto.
    pub fn modes(&mut self, scheduler: &str) -> Option<Vec<ScxMode>> {
        let (_, _, interface) = SCX_LOADER;
        // busctl prints: {"type":"au","data":[[0,1]]}
        let out = self
            .call(interface, "SchedulerModes", &["s", scheduler])
            .map_err(|reason| log::debug(|| format!("scx_loader: {reason}")))
            .ok()?;
        let answer: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
        let modes = answer.get("data")?.get(0)?.as_array()?;
        Some(
            modes
                .iter()
                .filter_map(|number| ScxMode::from_number(number.as_u64()? as u32))
                .collect(),
        )
    }
}

/// The sched_ext scheduler the kernel runs now, by `sched_ext` (`/sys/kernel/sched_ext`):
/// None while none is loaded or the kernel has no sched_ext.
pub fn scx_attached(sched_ext: &Path) -> Option<String> {
    let state = fs::read_to_string(sched_ext.join("state")).ok()?;
    if state.trim() != "enabled" {
        return None;
    }
    let ops = fs::read_to_string(sched_ext.join("root/ops")).ok()?;
    (!ops.trim().is_empty()).then(|| crate::schedlock::of_ops(&ops))
}

impl Knob for ScxKnob {
    /// Not while scx.service runs: GameCore switches nothing then, and asking scx_loader
    /// would wake it.
    fn read(&mut self) -> Option<String> {
        if self.service() == ScxService::Running {
            log::debug(|| format!("{SCX_SERVICE} runs; scx_loader is not asked"));
            return None;
        }
        self.loader()
            .map_err(|missing| {
                if let ScxMissing::Loader(reason) = missing {
                    log::debug(|| format!("scx_loader: {reason}"));
                }
            })
            .ok()
            .map(|loader| loader.current.to_string())
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        let value: ScxValue = value.parse().map_err(io::Error::other)?;
        let (_, _, interface) = SCX_LOADER;
        let result = match &value {
            ScxValue::None => self.call(interface, "StopScheduler", &[]),
            ScxValue::Mode(name, mode) => {
                let number = mode.number().to_string();
                self.call(interface, "SwitchScheduler", &["su", name, &number])
            }
            ScxValue::Args(name, args) => {
                let count = args.len().to_string();
                let mut all = vec!["sas", name.as_str(), count.as_str()];
                all.extend(args.iter().map(String::as_str));
                self.call(interface, "SwitchSchedulerWithArgs", &all)
            }
        };
        result
            .map(|_| ())
            .map_err(|reason| io::Error::other(format!("scx_loader: {reason}")))
    }

    fn enforce(&self) -> bool {
        false
    }

    /// A scheduler scx_loader lists and whose program it finds. Where the list cannot be had
    /// the value is tried, and a refusal shows as the error of the write. `none` is always
    /// there. Forced, a listed scheduler is tried even where its program is not found.
    /// Nothing, `none` included and forced or not, while scx.service runs or a scheduler runs
    /// that scx_loader did not start (`refused`).
    fn offers(&mut self, value: &str) -> Result<(), String> {
        if let Some(reason) = self.refused() {
            return Err(reason);
        }
        let name = match value.parse::<ScxValue>() {
            Ok(ScxValue::Mode(name, _) | ScxValue::Args(name, _)) => name,
            _ => return Ok(()),
        };
        let Some(listed) = self.schedulers() else {
            return Ok(());
        };
        let installed = self.installed(&listed);
        let offered = format!(
            "scx_loader offers only {} on this machine",
            installed.join(", ")
        );
        if !listed.contains(&name) {
            Err(offered)
        } else if !installed.contains(&name) && !self.forced {
            Err(format!("{name} is not installed ({offered})"))
        } else {
            Ok(())
        }
    }

    fn set_forced(&mut self, forced: bool) {
        self.forced = forced;
    }

    /// A mode scx_loader has no arguments of its own for with the scheduler is no mode of it:
    /// scx_loader would start the scheduler as in auto and still report the mode. It is set
    /// as auto, so that the status says what runs. Where scx_loader cannot be asked the value
    /// is written as it is.
    fn instead(&mut self, value: &str) -> Option<(String, String)> {
        let Ok(ScxValue::Mode(name, mode)) = value.parse::<ScxValue>() else {
            return None;
        };
        if mode == ScxMode::Auto || self.modes(&name)?.contains(&mode) {
            return None;
        }
        Some((
            ScxValue::Mode(name.clone(), ScxMode::Auto).to_string(),
            format!(
                "{name} has no {} mode in scx_loader, so it runs in auto",
                mode.key()
            ),
        ))
    }
}

/// A knob of which GameCore uses a few values only; any other is not offered, with `reason`.
pub struct Only {
    knob: Box<dyn Knob>,
    values: &'static [&'static str],
    reason: &'static str,
}

impl Only {
    pub fn new(knob: Box<dyn Knob>, values: &'static [&'static str], reason: &'static str) -> Only {
        Only {
            knob,
            values,
            reason,
        }
    }
}

impl Knob for Only {
    fn read(&mut self) -> Option<String> {
        self.knob.read()
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        self.knob.write(value)
    }

    fn enforce(&self) -> bool {
        self.knob.enforce()
    }

    fn begin(&mut self) {
        self.knob.begin();
    }

    fn end(&mut self) {
        self.knob.end();
    }

    fn set_forced(&mut self, forced: bool) {
        self.knob.set_forced(forced);
    }

    fn fits(&self, current: &str, want: &str) -> bool {
        self.knob.fits(current, want)
    }

    fn follows_drift(&self) -> bool {
        self.knob.follows_drift()
    }

    fn offers(&mut self, value: &str) -> Result<(), String> {
        if self.values.contains(&value) {
            self.knob.offers(value)
        } else {
            Err(self.reason.to_string())
        }
    }

    fn instead(&mut self, value: &str) -> Option<(String, String)> {
        self.knob.instead(value)
    }
}

/// One setting with two ways to reach it: `first` where that exists, else `second`.
///
/// Which one it is can change while the daemon runs (power-profiles-daemon is started later, or
/// stopped), so it is decided when a game starts to want the setting and holds until none does:
/// the value is put back through the way it was set. Without a game the knob is not asked at
/// all, so being ready for a change costs nothing while idle. A question from outside a game
/// (the start-up message, `gamecore status`) is answered by whichever way is there right then.
pub struct Fallback {
    first: Box<dyn Knob>,
    second: Box<dyn Knob>,
    /// What the two ways are called in a debug message.
    names: [&'static str; 2],
    /// While a game wants the setting: is `first` the way?
    held: Option<bool>,
}

impl Fallback {
    pub fn new(first: Box<dyn Knob>, second: Box<dyn Knob>, names: [&'static str; 2]) -> Fallback {
        Fallback {
            first,
            second,
            names,
            held: None,
        }
    }
}

impl Knob for Fallback {
    fn read(&mut self) -> Option<String> {
        match self.held {
            Some(true) => self.first.read(),
            Some(false) => self.second.read(),
            None => self.first.read().or_else(|| self.second.read()),
        }
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        if self.held.unwrap_or_else(|| self.first.read().is_some()) {
            self.first.write(value)
        } else {
            self.second.write(value)
        }
    }

    fn enforce(&self) -> bool {
        match self.held {
            Some(true) => self.first.enforce(),
            _ => self.second.enforce(),
        }
    }

    fn begin(&mut self) {
        let first = self.first.read().is_some();
        log::debug(|| {
            let [preferred, other] = self.names;
            if first {
                format!("a game wants this setting: switching it through {preferred}")
            } else {
                format!("a game wants this setting: {preferred} is not there, using {other}")
            }
        });
        self.held = Some(first);
    }

    fn end(&mut self) {
        self.held = None;
    }

    fn set_forced(&mut self, forced: bool) {
        self.first.set_forced(forced);
        self.second.set_forced(forced);
    }

    fn offers(&mut self, value: &str) -> Result<(), String> {
        if self.held.unwrap_or_else(|| self.first.read().is_some()) {
            self.first.offers(value)
        } else {
            self.second.offers(value)
        }
    }

    fn instead(&mut self, value: &str) -> Option<(String, String)> {
        if self.held.unwrap_or_else(|| self.first.read().is_some()) {
            self.first.instead(value)
        } else {
            self.second.instead(value)
        }
    }
}

/// Name and current value of every knob; None marks a setting this machine lacks.
pub fn read_all(knobs: &mut [(String, Box<dyn Knob>)]) -> Vec<(String, Option<String>)> {
    knobs
        .iter_mut()
        .map(|(name, knob)| (name.clone(), knob.read()))
        .collect()
}

pub const X3D_MODE: &str = "x3d_mode";
pub const SPLIT_LOCK: &str = "split_lock_mitigate";
pub const POWER_PROFILE: &str = "power_profile";
/// The sched_ext scheduler; profiles call it `scx_scheduler` (with `scx_mode`).
pub const SCHED_EXT: &str = "sched_ext";
/// logind's idle inhibitor, held while a game wants it; profiles call it `inhibit_idle`.
pub const IDLE_INHIBITOR: &str = "idle_inhibitor";

/// Why the CPU governor stands in for one power profile only.
///
/// Without power-profiles-daemon only "performance" can be had; "balanced" and "power-saver"
/// have no governor that means the same on every frequency driver, so they are not applicable
/// there.
pub const GOVERNOR_ONLY: &str = "power-profiles-daemon is not running; the CPU governor is \
                                 switched instead, and that can only do \"performance\"";

/// The knobs of this machine. The power profile is power-profiles-daemon's where that is
/// reachable, else the CPU governor stands in for "performance".
pub fn system_knobs() -> Vec<(String, Box<dyn Knob>)> {
    let power = Fallback::new(
        Box::new(PowerProfileKnob::default()),
        Box::new(Only::new(
            Box::new(FileKnob::each(
                "/sys/devices/system/cpu",
                "cpu",
                "cpufreq/scaling_governor",
            )),
            &["performance"],
            GOVERNOR_ONLY,
        )),
        ["power-profiles-daemon", "the CPU governor"],
    );
    vec![
        (
            X3D_MODE.to_string(),
            Box::new(FileKnob::each(
                "/sys/bus/platform/drivers/amd_x3d_vcache",
                "",
                "amd_x3d_mode",
            )),
        ),
        (
            SPLIT_LOCK.to_string(),
            Box::new(FileKnob::file("/proc/sys/kernel/split_lock_mitigate")),
        ),
        (POWER_PROFILE.to_string(), Box::new(power)),
        (SCHED_EXT.to_string(), Box::new(ScxKnob::default())),
        (
            IDLE_INHIBITOR.to_string(),
            Box::new(crate::idle::IdleKnob::default()),
        ),
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// Value before GameCore touched the setting.
    pub saved: String,
    /// Value GameCore wrote.
    pub set: String,
}

/// A value the games want that this machine does not offer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skipped {
    pub value: String,
    pub reason: String,
}

/// Makes the knob of a free setting from its name; None for a name that is none.
pub type MakeKnob = Box<dyn Fn(&str) -> Option<Box<dyn Knob>>>;

pub struct Tuner {
    knobs: Vec<(String, Box<dyn Knob>)>,
    /// How many of `knobs`, from the start, are the built-in ones; the others are free.
    fixed: usize,
    /// The free settings the configuration names (`set_free`), by the name of their knob.
    free: BTreeSet<String>,
    /// Names of free settings that lead to the same file as another name the configuration
    /// uses, with the name of their common knob: the file's own name (`set_free`).
    alias: BTreeMap<String, String>,
    make: MakeKnob,
    state_file: Option<PathBuf>,
    dry_run: bool,
    changed: BTreeMap<String, Changed>,
    /// The settings a game wants right now: their knobs were told to `begin`.
    wanted: BTreeSet<String>,
    failed: BTreeSet<(String, String)>,
    /// What GameCore had changed when it stepped aside for another tool: per setting the value
    /// it had found and the one it had written. See `step_aside` and `reclaim`.
    handed_over: BTreeMap<String, Changed>,
    /// Settings that are there but do nothing on this machine: never written.
    left_alone: BTreeSet<String>,
    /// Settings a game asked for whose knob could not be read: the machine lacks them.
    unavailable: BTreeSet<String>,
    /// Wishes for a value the machine does not offer: nothing is written for them. Decided
    /// when the wish comes up and kept while it stands, like the way to a setting.
    skipped: BTreeMap<String, Skipped>,
    /// Wishes the setting takes another value for (`Knob::instead`), by setting name and wish:
    /// that value and why. Asked once and kept while the setting is wanted.
    instead: BTreeMap<(String, String), Instead>,
    /// Settings no game wants any more that could not be put back: when to try again.
    retries: BTreeMap<String, Retry>,
    /// The last write that failed ran out of time: what it asked for may still come about.
    timed_out: bool,
    /// What a setting shows after a value was written, where that is another text
    /// (`Knob::rewords`), by setting name and value written.
    shown: BTreeMap<(String, String), String>,
}

/// When a setting that could not be put back is tried again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Retry {
    at: Instant,
    /// Time from the last try to `at`; doubles with every try, since a try may hold up the
    /// daemon (a systemd that does not answer).
    pause: Duration,
}

const FIRST_RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(300);

impl Retry {
    /// The next try after one that failed now; `before`: what was planned after the last one.
    pub(crate) fn after(before: Option<&Retry>) -> Retry {
        let pause = before.map_or(FIRST_RETRY, |retry| (retry.pause * 2).min(LONGEST_RETRY));
        Retry {
            at: Instant::now() + pause,
            pause,
        }
    }

    pub(crate) fn is_due(&self) -> bool {
        Instant::now() >= self.at
    }
}

/// The value written for a wish the setting takes another value for, and why.
#[derive(Debug, Clone, PartialEq)]
struct Instead {
    value: String,
    reason: String,
}

impl Tuner {
    pub fn new(
        knobs: Vec<(String, Box<dyn Knob>)>,
        state_file: Option<PathBuf>,
        dry_run: bool,
    ) -> Tuner {
        Tuner {
            fixed: knobs.len(),
            knobs,
            free: BTreeSet::new(),
            alias: BTreeMap::new(),
            make: Box::new(crate::free::knob),
            state_file,
            dry_run,
            changed: BTreeMap::new(),
            wanted: BTreeSet::new(),
            failed: BTreeSet::new(),
            handed_over: BTreeMap::new(),
            left_alone: BTreeSet::new(),
            unavailable: BTreeSet::new(),
            skipped: BTreeMap::new(),
            instead: BTreeMap::new(),
            retries: BTreeMap::new(),
            timed_out: false,
            shown: BTreeMap::new(),
        }
    }

    /// Free settings are made by `make` from here on, instead of on this machine (tests).
    #[cfg(test)]
    pub fn with_free_knobs(mut self, make: MakeKnob) -> Tuner {
        self.make = make;
        self
    }

    /// The free settings the configuration names now. A knob is made for each that has none;
    /// one that is not named any more goes once nothing of it is left to put back, which
    /// is at the next `apply` for one that is set at this moment.
    ///
    /// Names that lead to the same file (symbolic links below `/sys`) share one knob, named
    /// after the file itself, so that one value is remembered and put back for the file, and
    /// the game that started first has its way whichever name it used. A name no other leads
    /// along with keeps a knob of its own name.
    pub fn set_free(&mut self, names: BTreeSet<String>) {
        let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for name in &names {
            let file = self
                .knob(name)
                .and_then(|index| self.knobs[index].1.same_file())
                .unwrap_or_else(|| name.clone());
            files.entry(file).or_default().push(name.clone());
        }
        self.alias.clear();
        let mut keys = BTreeSet::new();
        for (file, group) in files {
            if let [name] = group.as_slice() {
                keys.insert(name.clone());
                continue;
            }
            for name in group.into_iter().filter(|name| *name != file) {
                self.alias.insert(name, file.clone());
            }
            self.knob(&file);
            keys.insert(file);
        }
        self.free = keys;
        self.prune();
    }

    /// The name of the knob for the setting `name`: the file's own name for a free setting
    /// that shares its file with another name ([`Tuner::set_free`]), else `name`.
    pub fn key<'a>(&'a self, name: &'a str) -> &'a str {
        self.alias.get(name).map_or(name, String::as_str)
    }

    /// `wishes` by the names of their knobs. Where two names of one profile lead to the same
    /// file, the first by name has its way (the configuration refuses such a profile, but a
    /// file can change under a running daemon).
    pub fn keyed(&self, wishes: BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut keyed = BTreeMap::new();
        for (name, value) in wishes {
            keyed.entry(self.key(&name).to_string()).or_insert(value);
        }
        keyed
    }

    /// Per free setting the configuration names, why it cannot be used on this machine;
    /// settings that can be used are left out. By the names the configuration uses.
    pub fn free_unavailable(&mut self) -> BTreeMap<String, String> {
        let mut names: Vec<String> = self.free.iter().cloned().collect();
        names.extend(self.alias.keys().cloned());
        let mut unavailable = BTreeMap::new();
        for name in names {
            let key = self.key(&name).to_string();
            let Some(index) = self.knob(&key) else {
                continue;
            };
            if let Some(why) = self.knobs[index].1.unavailable() {
                unavailable.insert(name, why);
            }
        }
        unavailable
    }

    /// The index of the knob called `name`, made first for a free setting that has none yet.
    fn knob(&mut self, name: &str) -> Option<usize> {
        if let Some(index) = self.knobs.iter().position(|(knob, _)| knob == name) {
            return Some(index);
        }
        crate::free::Kind::of(name)?;
        let knob = (self.make)(name)?;
        self.knobs.push((name.to_string(), knob));
        Some(self.knobs.len() - 1)
    }

    /// Let go of the free knobs nobody needs: not named by the configuration, not wanted by a
    /// game, nothing to restore and nothing handed over to another tool.
    fn prune(&mut self) {
        let mut index = self.fixed;
        while index < self.knobs.len() {
            let name = &self.knobs[index].0;
            let needed = self.free.contains(name)
                || self.wanted.contains(name)
                || self.changed.contains_key(name)
                || self.handed_over.contains_key(name);
            if needed {
                index += 1;
            } else {
                self.knobs.remove(index);
            }
        }
    }

    /// Name and current value of each free setting; None where the machine lacks it.
    pub fn read_free(&mut self) -> Vec<(String, Option<String>)> {
        read_all(&mut self.knobs[self.fixed..])
    }

    /// The settings that do nothing on this machine. From now on they are treated like settings
    /// the machine lacks: never written, whatever a profile asks for. One that is set at this
    /// moment goes back to its previous value at the next `apply`.
    pub fn leave_alone(&mut self, settings: BTreeSet<String>) {
        self.left_alone = settings;
    }

    /// Look whether this machine has the settings of these wishes (setting name and value),
    /// and what it writes for a wish it takes another value for: a game that is about to
    /// start asks for them, and what is said about it should already know (`not_written`).
    pub fn probe(&mut self, wishes: &BTreeMap<String, String>) {
        for (name, value) in &self.keyed(wishes.clone()) {
            if self.left_alone.contains(name) {
                continue;
            }
            if let Some(index) = self.knob(name) {
                let knob = &mut self.knobs[index].1;
                if knob.read().is_none() {
                    self.unavailable.insert(name.clone());
                    continue;
                }
                self.unavailable.remove(name);
                let key = (name.clone(), value.clone());
                if self.instead.contains_key(&key) {
                    continue;
                }
                // a value that is not offered is skipped, whatever would stand in for it
                if let Some((instead, reason)) = knob.instead(value) {
                    if knob.offers(value).is_ok() {
                        let value = instead;
                        self.instead.insert(key, Instead { value, reason });
                    }
                }
            }
        }
    }

    /// Which of these wishes (setting name and value) are not written on this machine, and
    /// why, in a few words: no effect here (`leave_alone`), the knob refused the value
    /// (`skipped`), or the machine lacks the setting.
    pub fn not_written(&self, wishes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        wishes
            .iter()
            .filter_map(|(asked, value)| {
                // said by the name asked for, looked up by the name of its knob
                let name = &self.key(asked).to_string();
                // the machine lacking it comes before a refusal: a knob may refuse a value
                // for that very reason, and the line should read the same before and after
                let why = if self.left_alone.contains(name) {
                    "no effect here, not written".to_string()
                } else if self.unavailable.contains(name) {
                    "not available here, not written".to_string()
                } else if let Some(instead) = self
                    .skipped
                    .get(name)
                    .is_none_or(|skipped| skipped.value != *value)
                    .then(|| self.instead.get(&(name.clone(), value.clone())))
                    .flatten()
                {
                    instead.reason.clone()
                } else {
                    let skipped = self.skipped.get(name)?;
                    if skipped.value != *value {
                        return None;
                    }
                    if skipped.reason.starts_with("not available here")
                        || skipped.reason.starts_with("no effect here")
                    {
                        format!("{}, not written", skipped.reason)
                    } else {
                        format!("not set here: {}", skipped.reason)
                    }
                };
                Some((asked.clone(), why))
            })
            .collect()
    }

    /// The settings `force_settings` names, by the name of the setting: their knobs are told,
    /// the others are told they are not.
    pub fn force(&mut self, settings: &BTreeSet<String>) {
        for (name, knob) in &mut self.knobs {
            knob.set_forced(settings.contains(name));
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.knobs.iter().map(|(name, _)| name.as_str())
    }

    pub fn changed(&self) -> &BTreeMap<String, Changed> {
        &self.changed
    }

    /// Per setting the value the games want right now that this machine does not offer.
    pub fn skipped(&self) -> &BTreeMap<String, Skipped> {
        &self.skipped
    }

    /// Undo what a previous run left behind when it died without cleaning up.
    pub fn recover(&mut self) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let leftover: BTreeMap<String, Changed> = serde_json::from_str(&text).unwrap_or_default();
        for (name, entry) in leftover {
            // a free setting the configuration does not name any more is made from its name
            let Some(index) = self.knob(&name) else {
                continue;
            };
            // Nothing was changed where the value already fitted. Writing it again could undo
            // what someone chose by hand meanwhile, or land on another way to the setting.
            if self.knobs[index].1.fits(&entry.saved, &entry.set) {
                continue;
            }
            if self.knobs[index].1.follows_drift() {
                // a state is put back only from the one GameCore left it in
                let current = match self.knobs[index].1.look() {
                    Ok(current) => current,
                    Err(error) => {
                        self.say_unreadable(&name, &error);
                        self.changed.insert(name, entry);
                        continue;
                    }
                };
                if current.as_deref() != Some(entry.set.as_str()) {
                    if current.as_deref() != Some(entry.saved.as_str()) {
                        log::info(format!(
                            "{name}: left at '{}' (changed by someone else since a previous run \
                             set it to '{}')",
                            current.unwrap_or_else(|| "?".to_string()),
                            entry.set
                        ));
                    }
                    continue;
                }
            }
            log::warn(format!(
                "restoring {name} to '{}' (left over from a previous run)",
                entry.saved
            ));
            // what cannot be put back now stays remembered: the next try is made by whoever
            // looks after the settings next (`gamecore restore-leftovers`, the next daemon)
            if !self.write(index, &entry.saved, None) {
                self.changed.insert(name, entry);
            }
        }
        self.persist();
        self.prune();
    }

    /// Bring every knob to its wanted value; a knob missing from `wanted` is restored.
    pub fn apply(&mut self, wanted: &BTreeMap<String, String>) {
        for index in 0..self.knobs.len() {
            let name = self.knobs[index].0.clone();
            // a setting without effect is never wanted, whatever the profiles say
            let want = wanted
                .get(&name)
                .filter(|_| !self.left_alone.contains(&name));
            let Some(want) = want.cloned() else {
                self.skipped.remove(&name);
                self.instead.retain(|(setting, _), _| *setting != name);
                self.restore(index);
                continue;
            };
            if self.wanted.insert(name.clone()) {
                self.knobs[index].1.begin();
            }
            match self.skipped.get(&name) {
                // the same wish as at the last scan: the answer stands
                Some(skipped) if skipped.value == want => {
                    self.put_back(index);
                    continue;
                }
                Some(_) => {
                    self.skipped.remove(&name);
                }
                None => {}
            }
            // a wish the setting takes another value for, as found before
            let wish = want.clone();
            let known = self.instead.get(&(name.clone(), wish.clone())).cloned();
            let want = known.as_ref().map_or(want, |instead| instead.value.clone());
            let entry = self.changed.get(&name).cloned();
            // A knob that is set once and not enforced needs no further look while the wish stands
            if entry.as_ref().is_some_and(|entry| entry.set == want)
                && !self.knobs[index].1.enforce()
            {
                continue;
            }
            // Nobody can say how a setting GameCore holds is now: it stays held until then
            if entry.is_some() {
                if let Err(error) = self.knobs[index].1.look() {
                    self.say_unreadable(&name, &error);
                    continue;
                }
            }
            if let Err(reason) = self.knobs[index].1.offers(&want) {
                // A remark, not a warning: one configuration is shared between machines.
                // What a weaker wish had set goes back; nothing stands in for the value.
                log::info(format!("{name}: '{want}' is not set: {reason}"));
                self.skipped.insert(
                    name,
                    Skipped {
                        value: want,
                        reason,
                    },
                );
                self.put_back(index);
                continue;
            }
            let want = match known {
                Some(_) => want,
                None => match self.knobs[index].1.instead(&want) {
                    Some((value, reason)) => {
                        log::info(format!("{name}: '{wish}' is set as '{value}': {reason}"));
                        self.instead.insert(
                            (name.clone(), wish),
                            Instead {
                                value: value.clone(),
                                reason,
                            },
                        );
                        value
                    }
                    None => want,
                },
            };
            let Some(current) = self.knobs[index].1.read() else {
                self.unavailable.insert(name);
                continue;
            };
            self.unavailable.remove(&name);
            self.retries.remove(&name);
            let fits = self.knobs[index].1.fits(&current, &want)
                || (entry.is_some() && self.shows(&name, &current, &want));
            match entry {
                None => {
                    // Remembered before it is written: a daemon killed between the two must
                    // leave the value to return to behind (`restore.json`), not a changed
                    // setting nobody knows of. Taken back when the write fails.
                    let message = format!("{name}: {current} -> {want}");
                    self.changed.insert(
                        name.clone(),
                        Changed {
                            saved: current.clone(),
                            set: want.clone(),
                        },
                    );
                    self.persist();
                    if !fits
                        && !self.write(index, &want, Some(message))
                        && self.unchanged(index, &current)
                    {
                        self.changed.remove(&name);
                        self.persist();
                    }
                }
                Some(entry) => {
                    // a dry run wrote nothing: the value it "set" last is where it goes on from
                    let current = if self.dry_run {
                        entry.set.clone()
                    } else {
                        current
                    };
                    // A state that serves the new wish as it is was not brought about for it: the
                    // entry keeps naming the state GameCore made, the one it puts back from.
                    if fits && self.knobs[index].1.follows_drift() {
                        continue;
                    }
                    let enforce = self.knobs[index].1.enforce();
                    let drifted = enforce && !fits && !self.dry_run;
                    // A knob that is set once is left to whoever changes it by hand. That
                    // holds when the games come to want another value, too: what is there is
                    // neither GameCore's value nor the new one, so it is someone's choice.
                    if !enforce
                        && !self.dry_run
                        && entry.set != want
                        && !self.shows(&name, &current, &entry.set)
                        && current != want
                    {
                        log::info(format!(
                            "{name}: left at '{current}' (changed by someone else while a game \
                             was running), '{want}' is not set"
                        ));
                        if let Some(entry) = self.changed.get_mut(&name) {
                            entry.set = want;
                        }
                        self.persist();
                        continue;
                    }
                    if entry.set != want || drifted {
                        // remembered before it is written, as above; the entry from before
                        // comes back when the write fails
                        let follows = self.knobs[index].1.follows_drift();
                        let mut next = entry.clone();
                        // a unit that came to run while it was to be quiet: that is what
                        // it goes back to
                        if follows && !fits && current != entry.set {
                            next.saved = current.clone();
                        }
                        next.set = want.clone();
                        self.changed.insert(name.clone(), next);
                        self.persist();
                        if !fits
                            && !self.write(
                                index,
                                &want,
                                Some(format!("{name}: {current} -> {want}")),
                            )
                            && self.unchanged(index, &current)
                        {
                            self.changed.insert(name.clone(), entry);
                            self.persist();
                        }
                    }
                }
            }
        }
        self.prune();
    }

    /// Everything back now, what could not be put back before included.
    pub fn restore_all(&mut self) {
        self.retries.clear();
        for index in 0..self.knobs.len() {
            self.restore(index);
        }
    }

    /// Leave the settings to another tool that changes some of them itself and puts back what
    /// it found (Feral GameMode): everything goes back as in `restore_all`, and what GameCore
    /// had changed is remembered.
    ///
    /// By the time GameCore notices the other tool, that tool has taken the values it found -
    /// GameCore's - for the original ones, and it writes them back when it is done. `reclaim`
    /// puts that right. Calling this again while the other tool is at work changes nothing.
    pub fn step_aside(&mut self) {
        // A dry run has written nothing the other tool could have taken for an original value
        if !self.dry_run {
            for (name, entry) in &self.changed {
                let fitted = self
                    .knobs
                    .iter()
                    .find(|(knob, _)| knob == name)
                    .is_some_and(|(_, knob)| knob.fits(&entry.saved, &entry.set));
                if !fitted {
                    // an entry from an earlier, unsettled turn holds the older original
                    self.handed_over
                        .entry(name.clone())
                        .or_insert_with(|| entry.clone());
                }
            }
        }
        // what cannot be put back now waits until the other tool is done
        for index in 0..self.knobs.len() {
            if !self.retries.contains_key(&self.knobs[index].0) {
                self.restore(index);
            }
        }
    }

    /// Is there anything left that `reclaim` would look at?
    pub fn has_handed_over(&self) -> bool {
        !self.handed_over.is_empty()
    }

    /// The other tool is done. A setting that now shows the value GameCore had written before
    /// it stepped aside was written back by that tool; the value to return to is the one
    /// GameCore had found. Such a setting becomes GameCore's own change again, so that the
    /// `apply` that follows keeps it for a game that wants it, or restores it.
    ///
    /// A setting GameCore has changed anew since needs no second look: `apply` read its value
    /// then. Everything else stays remembered, because the other tool may write late; call
    /// this before each `apply` until `forget_handed_over`.
    pub fn reclaim(&mut self) {
        let names: Vec<String> = self.handed_over.keys().cloned().collect();
        for name in names {
            let index = self.knobs.iter().position(|(knob, _)| *knob == name);
            let (Some(index), false) = (index, self.changed.contains_key(&name)) else {
                self.handed_over.remove(&name);
                continue;
            };
            let current = self.knobs[index].1.read();
            let written_back = self
                .handed_over
                .get(&name)
                .zip(current.as_deref())
                .is_some_and(|(entry, current)| self.shows(&name, current, &entry.set));
            if !written_back {
                continue;
            }
            if let Some(entry) = self.handed_over.remove(&name) {
                log::info(format!(
                    "{name}: is '{}' again, the value GameCore had set before it stepped aside; \
                     the value from before that is '{}'",
                    entry.set, entry.saved
                ));
                self.changed.insert(name, entry);
                self.persist();
            }
        }
    }

    /// Stop watching for late writes of the other tool: what a setting shows from now on is
    /// what someone wants it to be.
    pub fn forget_handed_over(&mut self) {
        self.handed_over.clear();
    }

    /// No game wants the setting any more: put it back and let its knob go.
    fn restore(&mut self, index: usize) {
        self.put_back(index);
        // still to be put back: the knob keeps the way it was set
        if self.changed.contains_key(&self.knobs[index].0) {
            return;
        }
        if self.wanted.remove(&self.knobs[index].0) {
            self.knobs[index].1.end();
        }
    }

    /// Is the setting still what it was before a write that failed? Not when nobody can say, or
    /// when what was asked for may still come about.
    fn unchanged(&mut self, index: usize, before: &str) -> bool {
        if !self.knobs[index].1.follows_drift() {
            return true;
        }
        !self.timed_out && matches!(self.knobs[index].1.look(), Ok(Some(now)) if now == before)
    }

    /// Is `current` what the setting `name` shows for the value `written`?
    fn shows(&self, name: &str, current: &str, written: &str) -> bool {
        current == written
            || self
                .shown
                .get(&(name.to_string(), written.to_string()))
                .is_some_and(|shown| shown == current)
    }

    /// Say once that the state of a setting cannot be read.
    fn say_unreadable(&mut self, name: &str, error: &str) {
        if self.failed.insert((name.to_string(), String::new())) {
            log::warn(format!(
                "{name}: its state cannot be read, and is looked at again later: {error}"
            ));
        }
    }

    /// The setting stays remembered as changed, and is tried again after a while.
    fn put_back_later(&mut self, name: String, entry: Changed) {
        let retry = Retry::after(self.retries.get(&name));
        self.changed.insert(name.clone(), entry);
        self.retries.insert(name, retry);
    }

    fn put_back(&mut self, index: usize) {
        let name = self.knobs[index].0.clone();
        if self.retries.get(&name).is_some_and(|retry| !retry.is_due()) {
            return;
        }
        let Some(entry) = self.changed.remove(&name) else {
            return;
        };
        let current = match self.knobs[index].1.look() {
            Ok(current) => current,
            Err(error) => {
                self.say_unreadable(&name, &error);
                self.put_back_later(name, entry);
                return;
            }
        };
        self.failed.remove(&(name.clone(), String::new()));
        if self.dry_run {
            if entry.saved != entry.set {
                log::info(format!(
                    "[dry run] {name}: {} -> {} (restored)",
                    entry.set, entry.saved
                ));
            }
        } else if current.as_deref() == Some(entry.saved.as_str()) {
            // already back
        } else if !current
            .as_deref()
            .is_some_and(|current| self.shows(&name, current, &entry.set))
        {
            // Someone else changed it meanwhile; their choice wins over our old snapshot
            let now = current.unwrap_or_else(|| "?".to_string());
            log::info(format!(
                "{name}: left at '{now}' (changed by someone else while a game was running)"
            ));
        } else {
            let message = format!("{name}: {} -> {} (restored)", entry.set, entry.saved);
            if !self.write(index, &entry.saved, Some(message)) {
                self.put_back_later(name, entry);
                return;
            }
        }
        self.retries.remove(&name);
        self.persist();
    }

    fn write(&mut self, index: usize, value: &str, message: Option<String>) -> bool {
        let name = self.knobs[index].0.clone();
        if self.dry_run {
            if let Some(message) = message {
                log::info(format!("[dry run] {message}"));
            }
            return true;
        }
        let key = (name.clone(), value.to_string());
        match self.knobs[index].1.write(value) {
            Ok(()) => {
                self.timed_out = false;
                self.failed.remove(&key);
                if let Some(message) = message {
                    log::info(message);
                }
                if self.knobs[index].1.rewords() {
                    match self.knobs[index].1.read() {
                        Some(shown) if shown != value => self.shown.insert(key, shown),
                        _ => self.shown.remove(&key),
                    };
                }
                true
            }
            Err(error) => {
                self.timed_out = error.kind() == io::ErrorKind::TimedOut;
                // Say it once, not on every scan
                if self.failed.insert(key) {
                    log::warn(format!("{name}: cannot set '{value}': {error}"));
                }
                false
            }
        }
    }

    fn persist(&self) {
        let Some(path) = &self.state_file else { return };
        if self.dry_run {
            return;
        }
        let result = if self.changed.is_empty() {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            let tmp = path.with_extension("tmp");
            fs::write(
                &tmp,
                serde_json::to_string(&self.changed).unwrap_or_default(),
            )
            .and_then(|()| fs::rename(&tmp, path))
        };
        if let Err(error) = result {
            log::warn(format!("cannot update {}: {error}", path.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn wanted(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// A switch of a kernel module: takes `1` and `0`, shows `Y` and `N`.
    struct Switch(std::rc::Rc<std::cell::RefCell<(String, usize)>>);

    impl Knob for Switch {
        fn read(&mut self) -> Option<String> {
            Some(self.0.borrow().0.clone())
        }

        fn write(&mut self, value: &str) -> io::Result<()> {
            let mut now = self.0.borrow_mut();
            let shown = if matches!(value, "1" | "Y") { "Y" } else { "N" };
            *now = (shown.to_string(), now.1 + 1);
            Ok(())
        }

        fn rewords(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_value_the_kernel_shows_in_other_words_is_written_once_and_goes_back() {
        let switch = std::rc::Rc::new(std::cell::RefCell::new(("N".to_string(), 0)));
        let knobs: Vec<(String, Box<dyn Knob>)> =
            vec![("switch".to_string(), Box::new(Switch(switch.clone())))];
        let mut tuner = Tuner::new(knobs, None, false);
        for _ in 0..3 {
            tuner.apply(&wanted(&[("switch", "1")]));
        }
        assert_eq!(*switch.borrow(), ("Y".to_string(), 1));
        tuner.apply(&BTreeMap::new());
        assert_eq!(switch.borrow().0, "N");
        // GameMode takes GameCore's value for the original and writes it back
        tuner.apply(&wanted(&[("switch", "1")]));
        tuner.step_aside();
        switch.borrow_mut().0 = "Y".to_string();
        tuner.reclaim();
        tuner.apply(&BTreeMap::new());
        assert_eq!(switch.borrow().0, "N");
    }

    fn file_tuner(dir: &TempDir, state: bool) -> Tuner {
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![
            (
                "mode".to_string(),
                Box::new(FileKnob::file(dir.path().join("mode"))),
            ),
            (
                "absent".to_string(),
                Box::new(FileKnob::file(dir.path().join("absent"))),
            ),
        ];
        Tuner::new(knobs, state.then(|| dir.path().join("restore.json")), false)
    }

    #[test]
    fn sets_and_restores_the_previous_value() {
        let dir = TempDir::new("tuner");
        fs::write(dir.path().join("mode"), "frequency\n").unwrap();
        let mut tuner = file_tuner(&dir, true);

        tuner.apply(&wanted(&[("mode", "cache"), ("absent", "1")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // a setting the machine lacks is skipped, not created
        assert!(!dir.path().join("absent").exists());
        assert!(dir.path().join("restore.json").exists());

        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
        assert!(tuner.changed().is_empty());
    }

    #[test]
    fn a_setting_without_effect_is_not_written() {
        let dir = TempDir::new("noeffect");
        fs::write(dir.path().join("mode"), "frequency\n").unwrap();
        fs::write(dir.path().join("split"), "1\n").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![
            (
                "mode".to_string(),
                Box::new(FileKnob::file(dir.path().join("mode"))),
            ),
            (
                "split".to_string(),
                Box::new(FileKnob::file(dir.path().join("split"))),
            ),
        ];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), false);
        tuner.leave_alone(BTreeSet::from(["split".to_string()]));

        tuner.apply(&wanted(&[("mode", "cache"), ("split", "0")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // the file exists and could be written, but writing it would change nothing
        assert_eq!(fs::read_to_string(dir.path().join("split")).unwrap(), "1\n");
        // nothing to restore, nothing remembered for it
        assert_eq!(
            tuner.changed().keys().collect::<Vec<_>>(),
            ["mode"],
            "{:?}",
            tuner.changed()
        );
        let state = fs::read_to_string(dir.path().join("restore.json")).unwrap();
        assert!(!state.contains("split"), "{state}");
        // it is still listed, so the status can show its value and say why it is left alone
        assert_eq!(tuner.names().collect::<Vec<_>>(), ["mode", "split"]);

        tuner.apply(&wanted(&[]));
        assert_eq!(fs::read_to_string(dir.path().join("split")).unwrap(), "1\n");
    }

    #[test]
    fn a_setting_follows_when_its_effect_changes() {
        let dir = TempDir::new("effect-changes");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        let wish = wanted(&[("mode", "cache")]);

        // without effect at first: left alone
        tuner.leave_alone(BTreeSet::from(["mode".to_string()]));
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );

        // looked at again (reload) and it works now: the running game gets it
        tuner.leave_alone(BTreeSet::new());
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );

        // and the other way round: what GameCore set goes back to the previous value
        tuner.leave_alone(BTreeSet::from(["mode".to_string()]));
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_setting_that_appears_later_is_applied_from_then_on() {
        // e.g. the X3D driver is loaded while a game runs
        let dir = TempDir::new("appears");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        let wish = wanted(&[("mode", "cache"), ("absent", "1")]);
        tuner.apply(&wish);
        assert!(!dir.path().join("absent").exists());

        fs::write(dir.path().join("absent"), "0").unwrap();
        tuner.apply(&wish);
        assert_eq!(fs::read_to_string(dir.path().join("absent")).unwrap(), "1");
        tuner.restore_all();
        assert_eq!(fs::read_to_string(dir.path().join("absent")).unwrap(), "0");
    }

    #[test]
    fn dry_run_does_not_report_a_setting_without_effect() {
        let dir = TempDir::new("dry-noeffect");
        fs::write(dir.path().join("split"), "1").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "split".to_string(),
            Box::new(FileKnob::file(dir.path().join("split"))),
        )];
        let mut tuner = Tuner::new(knobs, None, true);
        tuner.leave_alone(BTreeSet::from(["split".to_string()]));
        tuner.apply(&wanted(&[("split", "0")]));
        // a dry run remembers what it would have changed; here that is nothing
        assert!(tuner.changed().is_empty(), "{:?}", tuner.changed());
    }

    #[test]
    fn value_that_already_fits_is_left_alone_afterwards() {
        let dir = TempDir::new("fits");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
    }

    #[test]
    fn drift_is_corrected_and_a_changed_wish_is_followed() {
        let dir = TempDir::new("drift");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        // e.g. resume from suspend reset the value
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        tuner.apply(&wanted(&[("mode", "cache")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // another game wants something else; the original value is still what gets restored
        tuner.apply(&wanted(&[("mode", "other")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "other"
        );
        tuner.restore_all();
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
    }

    #[test]
    fn a_value_changed_by_someone_else_is_not_overwritten_on_restore() {
        struct Sticky(PathBuf);
        impl Knob for Sticky {
            fn read(&mut self) -> Option<String> {
                fs::read_to_string(&self.0).ok()
            }
            fn write(&mut self, value: &str) -> io::Result<()> {
                fs::write(&self.0, value)
            }
            fn enforce(&self) -> bool {
                false
            }
        }
        let dir = TempDir::new("manual");
        let path = dir.path().join("profile");
        fs::write(&path, "balanced").unwrap();
        let mut tuner = Tuner::new(
            vec![("profile".to_string(), Box::new(Sticky(path.clone())))],
            None,
            false,
        );
        tuner.apply(&wanted(&[("profile", "performance")]));
        fs::write(&path, "power-saver").unwrap();
        // not enforced while the game runs …
        tuner.apply(&wanted(&[("profile", "performance")]));
        assert_eq!(fs::read_to_string(&path).unwrap(), "power-saver");
        // … and not replaced by the old snapshot afterwards
        tuner.apply(&wanted(&[]));
        assert_eq!(fs::read_to_string(&path).unwrap(), "power-saver");
    }

    /// Another tool, GameMode say, writes a setting.
    fn other_tool_writes(dir: &TempDir, value: &str) {
        fs::write(dir.path().join("mode"), value).unwrap();
    }

    fn mode(dir: &TempDir) -> String {
        fs::read_to_string(dir.path().join("mode")).unwrap()
    }

    #[test]
    fn a_value_written_back_by_the_tool_gamecore_stepped_aside_for_is_put_right() {
        let dir = TempDir::new("handover");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        tuner.apply(&wanted(&[("mode", "cache")]));

        // the other tool starts, takes "cache" for the original value; GameCore steps aside
        tuner.step_aside();
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
        assert!(tuner.has_handed_over());
        // stepping aside again on the next scan changes nothing
        tuner.step_aside();

        // the other tool is done and writes back what it took for the original value
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        // no game wants the setting any more: it returns to the value from before GameCore
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.changed().is_empty());
        assert!(!tuner.has_handed_over());
    }

    #[test]
    fn a_value_written_back_is_kept_for_a_game_that_wants_it_and_restored_after_it() {
        let dir = TempDir::new("handover-game");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        other_tool_writes(&dir, "cache");

        tuner.reclaim();
        tuner.apply(&wanted(&[("mode", "cache")]));
        assert_eq!(mode(&dir), "cache");
        // what will return is the value from before GameCore, not the one written back
        assert_eq!(tuner.changed()["mode"].saved, "frequency");
        assert!(dir.path().join("restore.json").exists());
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
    }

    #[test]
    fn a_late_write_back_is_put_right_until_the_handed_over_values_are_forgotten() {
        let dir = TempDir::new("handover-late");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();

        // the other tool is reported done, but has not written yet
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.has_handed_over());
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");

        // after that the same value is somebody's choice
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        tuner.forget_handed_over();
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "cache");
    }

    #[test]
    fn handed_over_values_do_not_override_what_gamecore_or_someone_else_set_since() {
        let dir = TempDir::new("handover-other");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();

        // someone picks a third value while the other tool is at work: theirs stays
        other_tool_writes(&dir, "other");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "other");

        // a game takes the setting over from that value; "cache" is GameCore's own write now
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.reclaim();
        assert!(!tuner.has_handed_over());
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "other");
    }

    #[test]
    fn stepping_aside_twice_before_the_first_turn_is_settled_keeps_the_older_original() {
        let dir = TempDir::new("handover-twice");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        // done, not written yet; GameCore has nothing to set, and the tool starts again
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        tuner.step_aside();
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
    }

    #[test]
    fn a_value_that_already_fitted_or_a_dry_run_hands_nothing_over() {
        let dir = TempDir::new("handover-none");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        // GameCore wrote nothing, so there is nothing another tool could write back wrongly
        assert!(!tuner.has_handed_over());

        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "mode".to_string(),
            Box::new(FileKnob::file(dir.path().join("mode"))),
        )];
        let mut dry = Tuner::new(knobs, None, true);
        dry.apply(&wanted(&[("mode", "cache")]));
        dry.step_aside();
        assert!(!dry.has_handed_over());
        assert_eq!(mode(&dir), "frequency");
    }

    /// A tuner without built-in knobs whose free settings live below `dir/free`, with a state
    /// file.
    fn free_tuner(dir: &TempDir) -> Tuner {
        let free = dir.path().join("free");
        fs::create_dir_all(free.join("proc/sys/vm")).unwrap();
        Tuner::new(Vec::new(), Some(dir.path().join("restore.json")), false).with_free_knobs(
            Box::new(move |name| {
                let roots = crate::hardware::Roots::under(&free);
                Some(Box::new(crate::free::knob_under(name, &roots)?) as Box<dyn Knob>)
            }),
        )
    }

    fn sysctl(dir: &TempDir, name: &str) -> PathBuf {
        dir.path().join("free/proc/sys/vm").join(name)
    }

    #[test]
    fn free_settings_come_and_go_with_the_configuration() {
        let dir = TempDir::new("free-names");
        let mut tuner = free_tuner(&dir);
        fs::write(sysctl(&dir, "swappiness"), "60\n").unwrap();
        fs::write(sysctl(&dir, "compaction_proactiveness"), "20\n").unwrap();
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect();

        tuner.set_free(names(&[
            "vm.swappiness",
            "vm.compaction_proactiveness",
            "x3d",
        ]));
        // not a free setting's name: no knob
        assert_eq!(
            tuner.names().collect::<Vec<_>>(),
            ["vm.compaction_proactiveness", "vm.swappiness"]
        );
        assert_eq!(
            tuner.read_free(),
            [
                (
                    "vm.compaction_proactiveness".to_string(),
                    Some("20".to_string())
                ),
                ("vm.swappiness".to_string(), Some("60".to_string()))
            ]
        );
        tuner.apply(&wanted(&[("vm.swappiness", "10")]));
        assert_eq!(
            fs::read_to_string(sysctl(&dir, "swappiness")).unwrap(),
            "10"
        );

        // the configuration drops both: the unused one goes at once, the set one once it is back
        tuner.set_free(BTreeSet::new());
        assert_eq!(tuner.names().collect::<Vec<_>>(), ["vm.swappiness"]);
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(sysctl(&dir, "swappiness")).unwrap(),
            "60"
        );
        assert_eq!(tuner.names().count(), 0);
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn what_is_not_written_says_why_before_and_after_the_first_scan() {
        let dir = TempDir::new("not-written");
        let mut tuner = free_tuner(&dir);
        fs::write(sysctl(&dir, "swappiness"), "60\n").unwrap();
        fs::write(sysctl(&dir, "dirty_ratio"), "20\n").unwrap();
        tuner.leave_alone(BTreeSet::from(["vm.dirty_ratio".to_string()]));
        let wishes = wanted(&[
            ("vm.swappiness", "10"),
            ("vm.dirty_ratio", "5"),
            ("vm.not_here", "1"),
        ]);
        let expected = BTreeMap::from([
            (
                "vm.dirty_ratio".to_string(),
                "no effect here, not written".to_string(),
            ),
            (
                "vm.not_here".to_string(),
                "not available here, not written".to_string(),
            ),
        ]);
        // before a game's settings are applied, a look tells what the machine lacks
        assert!(tuner.not_written(&wishes).keys().eq(["vm.dirty_ratio"]));
        tuner.probe(&wishes);
        assert_eq!(tuner.not_written(&wishes), expected);
        // and applying them says the same
        tuner.apply(&wishes);
        assert_eq!(tuner.not_written(&wishes), expected);
        assert_eq!(
            fs::read_to_string(sysctl(&dir, "swappiness")).unwrap(),
            "10"
        );
    }

    #[test]
    fn a_free_setting_left_by_a_dead_run_is_restored_from_its_name_alone() {
        let dir = TempDir::new("free-recover");
        let mut first = free_tuner(&dir);
        fs::write(sysctl(&dir, "swappiness"), "60\n").unwrap();
        first.set_free(BTreeSet::from(["vm.swappiness".to_string()]));
        first.apply(&wanted(&[("vm.swappiness", "10")]));
        drop(first); // killed

        // the next run's configuration does not name it
        let mut second = free_tuner(&dir);
        second.recover();
        assert_eq!(
            fs::read_to_string(sysctl(&dir, "swappiness")).unwrap(),
            "60"
        );
        assert_eq!(second.names().count(), 0);
        assert!(!dir.path().join("restore.json").exists());

        // a name in the state file that is no valid one is not followed anywhere
        fs::write(
            dir.path().join("restore.json"),
            r#"{"/sys/../etc/x":{"saved":"a","set":"b"},"vm..x":{"saved":"a","set":"b"}}"#,
        )
        .unwrap();
        let mut third = free_tuner(&dir);
        third.recover();
        assert_eq!(third.names().count(), 0);
    }

    #[test]
    fn leftovers_of_a_dead_run_are_restored_on_start() {
        let dir = TempDir::new("recover");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut first = file_tuner(&dir, true);
        first.apply(&wanted(&[("mode", "cache")]));
        drop(first); // died without restoring

        let mut second = file_tuner(&dir, true);
        second.recover();
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
    }

    /// A setting that looks into the state file whenever it is written, and remembers what it
    /// found there: what a daemon killed in the middle of the write would leave behind.
    struct Witness {
        file: FileKnob,
        state: PathBuf,
        seen: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    }
    impl Knob for Witness {
        fn read(&mut self) -> Option<String> {
            self.file.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            let state = fs::read_to_string(&self.state).unwrap_or_default();
            self.seen.borrow_mut().push(state);
            self.file.write(value)
        }
    }

    #[test]
    fn a_value_is_remembered_before_it_is_written() {
        let dir = TempDir::new("write-ahead");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let state = dir.path().join("restore.json");
        let knob = Witness {
            file: FileKnob::file(dir.path().join("mode")),
            state: state.clone(),
            seen: seen.clone(),
        };
        let mut tuner = Tuner::new(
            vec![("mode".to_string(), Box::new(knob))],
            Some(state),
            false,
        );
        tuner.apply(&wanted(&[("mode", "cache")]));
        // drift while the game runs: written again, with the entry already in place
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        tuner.apply(&wanted(&[("mode", "cache")]));
        let seen = seen.borrow().clone();
        assert_eq!(seen.len(), 2);
        for state in &seen {
            assert!(
                state.contains(r#""mode":{"saved":"frequency","set":"cache"}"#),
                "{state}"
            );
        }
        tuner.restore_all();
        assert!(!dir.path().join("restore.json").exists());
    }

    /// Two ways to one setting, as files: `ppd` stands for power-profiles-daemon, which is
    /// there or not, `governor` for the CPU governor. Reads of `ppd` are counted in `asked`.
    struct Counted(FileKnob, std::rc::Rc<std::cell::Cell<u32>>);
    impl Knob for Counted {
        fn read(&mut self) -> Option<String> {
            self.1.set(self.1.get() + 1);
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
    }

    fn two_ways(dir: &TempDir) -> (Tuner, std::rc::Rc<std::cell::Cell<u32>>) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let knob = Fallback::new(
            Box::new(Counted(
                FileKnob::file(dir.path().join("ppd")),
                std::rc::Rc::clone(&asked),
            )),
            Box::new(FileKnob::file(dir.path().join("governor"))),
            ["ppd", "governor"],
        );
        let tuner = Tuner::new(vec![("power".to_string(), Box::new(knob))], None, false);
        (tuner, asked)
    }

    fn value(dir: &TempDir, file: &str) -> String {
        fs::read_to_string(dir.path().join(file)).unwrap()
    }

    #[test]
    fn the_way_to_a_setting_is_chosen_when_a_game_starts_not_when_the_daemon_does() {
        let dir = TempDir::new("ways");
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        let (mut tuner, _) = two_ways(&dir);
        let game = wanted(&[("power", "performance")]);

        // power-profiles-daemon is not there yet: the governor it is
        assert_eq!(
            read_all(&mut tuner.knobs),
            [("power".to_string(), Some("powersave".to_string()))]
        );
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");

        // it appears while the game runs: the game stays with the way it began with, and the
        // value goes back that way
        fs::write(dir.path().join("ppd"), "balanced").unwrap();
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "governor"), "powersave");
        assert_eq!(value(&dir, "ppd"), "balanced");

        // the next game finds it and uses it
        tuner.apply(&game);
        assert_eq!(value(&dir, "ppd"), "performance");
        assert_eq!(value(&dir, "governor"), "powersave");
        // ... and is not left stranded when it goes away meanwhile
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "ppd"), "balanced");
        fs::remove_file(dir.path().join("ppd")).unwrap();
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");
    }

    #[test]
    fn being_ready_for_another_way_costs_nothing_while_no_game_runs() {
        let dir = TempDir::new("idle");
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        let (mut tuner, asked) = two_ways(&dir);
        for _ in 0..50 {
            tuner.apply(&wanted(&[]));
        }
        assert_eq!(asked.get(), 0);

        // a game: asked once, when it starts, however long it runs
        let game = wanted(&[("power", "performance")]);
        for _ in 0..50 {
            tuner.apply(&game);
        }
        assert_eq!(asked.get(), 1);
        for _ in 0..50 {
            tuner.apply(&wanted(&[]));
        }
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_dead_run_that_changed_nothing_leaves_nothing_to_restore() {
        let dir = TempDir::new("recover-same");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut first = file_tuner(&dir, true);
        // the value already fitted when the game started
        first.apply(&wanted(&[("mode", "cache")]));
        assert!(dir.path().join("restore.json").exists());
        drop(first);
        // someone set another value by hand before the daemon came back
        fs::write(dir.path().join("mode"), "frequency").unwrap();

        let mut second = file_tuner(&dir, true);
        second.recover();
        assert_eq!(value(&dir, "mode"), "frequency");
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn dry_run_writes_nothing() {
        let dir = TempDir::new("dry");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "mode".to_string(),
            Box::new(FileKnob::file(dir.path().join("mode"))),
        )];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), true);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_dry_run_goes_on_from_the_value_it_set_last() {
        let dir = TempDir::new("dry-handover");
        fs::write(dir.path().join("mode"), "balanced").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "mode".to_string(),
            Box::new(FileKnob::file(dir.path().join("mode"))),
        )];
        let mut tuner = Tuner::new(knobs, None, true);
        let ((), lines) = crate::log::kept(|| {
            tuner.apply(&wanted(&[("mode", "performance")]));
            // the game that had its way ends, the other one's wish follows
            tuner.apply(&wanted(&[("mode", "power-saver")]));
            tuner.apply(&wanted(&[]));
        });
        assert_eq!(
            lines,
            [
                "[dry run] mode: balanced -> performance",
                "[dry run] mode: performance -> power-saver",
                "[dry run] mode: power-saver -> balanced (restored)",
            ]
        );
        assert_eq!(value(&dir, "mode"), "balanced");
    }

    /// A stand-in for busctl: a shell script that gets the same arguments, without the
    /// timeout every call has first. `$1` is the verb.
    fn fake_bus(script: &str) -> PowerProfileKnob {
        let script = format!(
            r#"case "$1" in --timeout=*) shift ;; esac
            {script}"#
        );
        PowerProfileKnob::with_command(&["/bin/sh", "-c", &script, "busctl"])
    }

    #[test]
    fn power_profiles_daemon_is_given_a_few_seconds_and_asked_once_more_without_an_answer() {
        let dir = TempDir::new("ppd-lost");
        let calls = dir.path().join("calls");
        let lose = dir.path().join("lose");
        let options = dir.path().join("options");
        // no answer while `lose` holds a number above 0, which goes down by one per call
        let script = format!(
            r#"echo "$1" >> '{options}'; shift
            echo "$1" >> '{calls}'
            lose=$(cat '{lose}' 2>/dev/null || echo 0)
            if [ "$lose" -gt 0 ]; then
              echo $((lose - 1)) > '{lose}'
              echo "Call failed: Connection timed out" >&2; exit 1
            fi
            case "$1" in
              get-property) echo 's "balanced"' ;;
              set-property) : ;;
            esac"#,
            options = options.display(),
            calls = calls.display(),
            lose = lose.display(),
        );
        let mut knob = PowerProfileKnob::with_command(&["/bin/sh", "-c", &script, "busctl"]);
        let lines = |path: &Path| fs::read_to_string(path).unwrap_or_default().lines().count();
        assert_eq!(knob.read().as_deref(), Some("balanced"));
        // busctl waits 5 seconds, not its own 25
        let options = fs::read_to_string(&options).unwrap();
        assert_eq!(options.lines().next(), Some("--timeout=5"));
        // the call that wakes it gets no answer: asked once more
        fs::write(&calls, "").unwrap();
        fs::write(&lose, "1").unwrap();
        assert_eq!(knob.read().as_deref(), Some("balanced"));
        assert_eq!(lines(&calls), 2);
        fs::write(&lose, "1").unwrap();
        knob.write("performance").unwrap();
        // twice no answer: the error says so
        fs::write(&lose, "2").unwrap();
        let error = knob.write("performance").unwrap_err().to_string();
        assert_eq!(
            error,
            "power-profiles-daemon: Call failed: Connection timed out"
        );
    }

    #[test]
    fn the_reason_power_profiles_daemon_gives_for_a_refusal_is_in_the_error() {
        // what busctl prints when polkit is missing and the daemon turns even root away
        let mut knob = fake_bus(
            r#"case "$1" in
                 get-property) echo 's "balanced"' ;;
                 *) echo "Failed to set property ActiveProfile on interface $4: Access denied" >&2
                    exit 1 ;;
               esac"#,
        );
        assert_eq!(knob.read().as_deref(), Some("balanced"));
        let error = knob.write("performance").unwrap_err().to_string();
        assert_eq!(
            error,
            "power-profiles-daemon: Failed to set property ActiveProfile on interface \
             org.freedesktop.UPower.PowerProfiles: Access denied"
        );

        // a refusal without a word, and a bus program that is not there
        let mut silent = fake_bus(r#"[ "$1" = get-property ] && echo 's "balanced"'"#);
        let error = silent.write("performance").unwrap_err().to_string();
        assert!(
            error.starts_with("power-profiles-daemon: /bin/sh ended with exit status: 1"),
            "{error}"
        );
        let mut missing = PowerProfileKnob::with_command(&["/nonexistent/busctl"]);
        assert_eq!(missing.read(), None);
        let error = missing.write("performance").unwrap_err().to_string();
        assert_eq!(error, "power-profiles-daemon is not reachable");
    }

    #[test]
    fn the_older_bus_name_of_power_profiles_daemon_is_tried_second() {
        let mut knob = fake_bus(
            r#"[ "$2" = net.hadess.PowerProfiles ] || exit 1
               if [ "$1" = get-property ]; then echo 's "power-saver"'; fi"#,
        );
        assert_eq!(knob.read().as_deref(), Some("power-saver"));
        assert_eq!(knob.service, Some(PPD[1]));
        knob.write("balanced").unwrap();
    }

    #[test]
    fn one_knob_can_cover_several_files() {
        let dir = TempDir::new("each");
        for cpu in ["cpu0", "cpu1", "cpuidle"] {
            fs::create_dir_all(dir.path().join(cpu).join("cpufreq")).unwrap();
        }
        fs::write(dir.path().join("cpu0/cpufreq/gov"), "powersave").unwrap();
        fs::write(dir.path().join("cpu1/cpufreq/gov"), "powersave").unwrap();
        let mut knob = FileKnob::each(dir.path(), "cpu", "cpufreq/gov");
        assert_eq!(knob.read().as_deref(), Some("powersave"));
        knob.write("performance").unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("cpu1/cpufreq/gov")).unwrap(),
            "performance"
        );
        assert!(!dir.path().join("cpuidle/cpufreq/gov").exists());
    }

    /// Like power-profiles-daemon: set once, then left to whoever changes it by hand.
    struct SetOnce(FileKnob);

    impl Knob for SetOnce {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
    }

    /// A knob that takes only some values, and counts how often it is asked about one.
    struct Choosy(
        FileKnob,
        &'static [&'static str],
        std::rc::Rc<std::cell::Cell<u32>>,
        bool,
    );

    impl Knob for Choosy {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            assert!(self.1.contains(&value), "'{value}' was written");
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            self.3
        }
        fn offers(&mut self, value: &str) -> Result<(), String> {
            self.2.set(self.2.get() + 1);
            if self.1.contains(&value) {
                Ok(())
            } else {
                Err(format!("only {} here", self.1.join(", ")))
            }
        }
    }

    fn choosy(dir: &TempDir, enforce: bool) -> (Tuner, std::rc::Rc<std::cell::Cell<u32>>) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let knob = Choosy(
            FileKnob::file(dir.path().join("power")),
            &["balanced", "power-saver"],
            std::rc::Rc::clone(&asked),
            enforce,
        );
        let state = Some(dir.path().join("restore.json"));
        let tuner = Tuner::new(vec![("power".to_string(), Box::new(knob))], state, false);
        (tuner, asked)
    }

    #[test]
    fn a_value_the_machine_does_not_offer_is_skipped_with_the_reason() {
        for enforce in [false, true] {
            let dir = TempDir::new("skipped");
            fs::write(dir.path().join("power"), "balanced").unwrap();
            let (mut tuner, asked) = choosy(&dir, enforce);
            assert!(tuner.skipped().is_empty());

            // not offered: nothing is written, nothing is remembered to restore
            let fast = wanted(&[("power", "performance")]);
            for _ in 0..20 {
                tuner.apply(&fast);
            }
            assert_eq!(value(&dir, "power"), "balanced");
            assert!(tuner.changed().is_empty());
            assert!(!dir.path().join("restore.json").exists());
            let skipped = &tuner.skipped()["power"];
            assert_eq!(skipped.value, "performance");
            assert_eq!(skipped.reason, "only balanced, power-saver here");
            assert_eq!(asked.get(), 1, "decided once per wish, not on every scan");

            // another wish is looked at again, and set
            let slow = wanted(&[("power", "power-saver")]);
            tuner.apply(&slow);
            assert_eq!(value(&dir, "power"), "power-saver");
            assert!(tuner.skipped().is_empty());
            assert_eq!(tuner.changed()["power"].saved, "balanced");

            // back to the wish that cannot be had: what the weaker wish had set goes back
            tuner.apply(&fast);
            assert_eq!(value(&dir, "power"), "balanced");
            assert!(tuner.changed().is_empty());
            assert_eq!(tuner.skipped()["power"].value, "performance");

            // no wish, no remark
            tuner.apply(&wanted(&[]));
            assert!(tuner.skipped().is_empty());
            assert_eq!(value(&dir, "power"), "balanced");
        }
    }

    #[test]
    fn a_profile_chosen_by_hand_stays_when_the_games_come_to_want_another_one() {
        let dir = TempDir::new("by-hand");
        fs::write(dir.path().join("power"), "balanced").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "power".to_string(),
            Box::new(SetOnce(FileKnob::file(dir.path().join("power")))),
        )];
        let mut tuner = Tuner::new(knobs, None, false);
        let fast = wanted(&[("power", "performance")]);
        let slow = wanted(&[("power", "power-saver")]);

        // untouched by anyone else: the new wish is written
        tuner.apply(&fast);
        tuner.apply(&slow);
        assert_eq!(value(&dir, "power"), "power-saver");
        tuner.apply(&fast);
        assert_eq!(value(&dir, "power"), "performance");

        // someone picks a profile by hand while the game runs; then the wish changes
        fs::write(dir.path().join("power"), "by-hand").unwrap();
        tuner.apply(&fast);
        tuner.apply(&slow);
        assert_eq!(value(&dir, "power"), "by-hand");
        tuner.apply(&fast);
        assert_eq!(value(&dir, "power"), "by-hand");
        // and it stays when the last game ends
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "power"), "by-hand");
        assert!(tuner.changed().is_empty());
    }

    #[test]
    fn without_power_profiles_daemon_the_governor_can_only_do_performance() {
        let dir = TempDir::new("governor-only");
        fs::write(dir.path().join("governor"), "schedutil").unwrap();
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let ways = || {
            Fallback::new(
                Box::new(Choosy(
                    FileKnob::file(dir.path().join("ppd")),
                    &["balanced", "power-saver"],
                    std::rc::Rc::clone(&asked),
                    false,
                )),
                Box::new(Only::new(
                    Box::new(FileKnob::file(dir.path().join("governor"))),
                    &["performance"],
                    "the governor can only do performance",
                )),
                ["ppd", "governor"],
            )
        };
        let mut tuner = Tuner::new(vec![("power".to_string(), Box::new(ways()))], None, false);

        for profile in ["balanced", "power-saver"] {
            tuner.apply(&wanted(&[("power", profile)]));
            assert_eq!(value(&dir, "governor"), "schedutil", "{profile}");
            let skipped = &tuner.skipped()["power"];
            assert_eq!(
                (skipped.value.as_str(), skipped.reason.as_str()),
                (profile, "the governor can only do performance")
            );
        }
        tuner.apply(&wanted(&[("power", "performance")]));
        assert_eq!(value(&dir, "governor"), "performance");
        assert!(tuner.skipped().is_empty());
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "governor"), "schedutil");

        // power-profiles-daemon is there: its profiles count, the governor is not touched
        fs::write(dir.path().join("ppd"), "balanced").unwrap();
        tuner.apply(&wanted(&[("power", "power-saver")]));
        assert_eq!(value(&dir, "ppd"), "power-saver");
        tuner.apply(&wanted(&[("power", "performance")]));
        assert_eq!(value(&dir, "ppd"), "balanced");
        assert_eq!(
            tuner.skipped()["power"].reason,
            "only balanced, power-saver here"
        );
        assert_eq!(value(&dir, "governor"), "schedutil");

        // asked from outside a game: whichever way is there right then
        let mut idle = ways();
        assert!(idle.offers("balanced").is_ok());
        fs::remove_file(dir.path().join("ppd")).unwrap();
        assert!(idle.offers("balanced").is_err());
        assert!(idle.offers("performance").is_ok());
    }

    #[test]
    fn the_profiles_power_profiles_daemon_offers_are_asked_for() {
        // busctl --json=short get-property ... Profiles, as power-profiles-daemon 0.30 answers
        let script = r#"if [ "$1" = --json=short ] && [ "$6" = Profiles ]; then
                 echo '{"type":"aa{sv}","data":[{"Profile":{"type":"s","data":"power-saver"},"Driver":{"type":"s","data":"placeholder"}},{"Profile":{"type":"s","data":"balanced"},"CpuDriver":{"type":"s","data":"amd_pstate"}}]}'
               elif [ "$1" = get-property ]; then echo 's "balanced"'; fi"#;
        let mut knob = fake_bus(script);
        assert_eq!(
            knob.profiles(),
            Some(vec!["power-saver".to_string(), "balanced".to_string()])
        );
        assert!(knob.offers("balanced").is_ok());
        assert!(knob.offers("power-saver").is_ok());
        assert_eq!(
            knob.offers("performance").unwrap_err(),
            "power-profiles-daemon offers only power-saver, balanced on this machine"
        );

        // no list to be had: the value is tried, and a refusal is reported as before
        let mut mute = fake_bus(r#"[ "$1" = get-property ] && echo 's "balanced"'"#);
        assert_eq!(mute.profiles(), None);
        assert!(mute.offers("performance").is_ok());
        let mut garbled = fake_bus(r#"echo 's "balanced"'"#);
        assert_eq!(garbled.profiles(), None);
        let mut missing = PowerProfileKnob::with_command(&["/nonexistent/busctl"]);
        assert_eq!(missing.profiles(), None);
    }

    /// A stand-in for scx_loader behind busctl, with its state in `dir`: the file `current`
    /// holds the scheduler ("unknown" for none), `mode` its number, `args` one argument per
    /// line, `modes-<scheduler>` the answer to `SchedulerModes` where it differs (all five for
    /// scx_lavd, auto for the others). Every call is appended to `calls`, one line each, and
    /// busctl's own options before it to `options`. As long as the file `lose` holds a number
    /// above 0 a call gets no answer, as when the call that wakes scx_loader is lost, and the
    /// number goes down by one. The first three arguments are `--timeout=…`, `--json=short`
    /// and `--`; after them come verb, bus name, path, interface, method, signature and the
    /// arguments of the method.
    fn fake_scx(dir: &TempDir) -> ScxKnob {
        let sys = dir.path().join("sys");
        fs::create_dir_all(sys.join("kernel/sched_ext")).unwrap();
        fs::write(dir.path().join("current"), "unknown").unwrap();
        fs::write(dir.path().join("mode"), "0").unwrap();
        fs::write(dir.path().join("args"), "").unwrap();
        let script = format!(
            r#"cd '{}' || exit 9
            echo "$1 $2 $3" >> options
            shift 3
            echo "$*" >> calls
            lose=$(cat lose 2>/dev/null || echo 0)
            if [ "$lose" -gt 0 ]; then
              echo $((lose - 1)) > lose
              echo "Call failed: Connection timed out" >&2; exit 1
            fi
            case "$5" in
              GetAll)
                printf '{{"type":"a{{sv}}","data":[{{"CurrentScheduler":{{"type":"s","data":"%s"}},"SchedulerMode":{{"type":"u","data":%s}},"CurrentSchedulerArgs":{{"type":"as","data":[' "$(cat current)" "$(cat mode)"
                sep=""
                while IFS= read -r arg; do printf '%s"%s"' "$sep" "$arg"; sep=","; done < args
                printf ']}},"SupportedSchedulers":{{"type":"as","data":["scx_bpfland","scx_lavd","scx_rusty"]}}}}]}}\n' ;;
              SwitchScheduler) echo "$7" > current; echo "$8" > mode; : > args ;;
              SwitchSchedulerWithArgs)
                echo "$7" > current; echo 0 > mode; shift 8; printf '%s\n' "$@" > args ;;
              StopScheduler) echo unknown > current; : > args ;;
              SchedulerModes)
                if [ -f "modes-$7" ]; then cat "modes-$7"
                elif [ "$7" = scx_lavd ]; then echo '{{"type":"au","data":[[0,1,2,3,4]]}}'
                else echo '{{"type":"au","data":[[0]]}}'; fi ;;
              *) echo "Unknown method $5" >&2; exit 1 ;;
            esac"#,
            dir.path().display()
        );
        // every scheduler of the list installed where scx_loader looks
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        for name in ["scx_bpfland", "scx_lavd", "scx_rusty"] {
            executable(&bin.join(name));
        }
        // systemd as a stand-in too, with its own `calls`: neither scx.service nor scx_loader's
        // unit is installed until a test says so (`fake_unit` below `dir/systemd`)
        let systemd = dir.path().join("systemd");
        fs::create_dir_all(&systemd).unwrap();
        let systemctl = crate::units::tests::fake_systemctl(&systemd);
        ScxKnob::with_command(&["/bin/sh", "-c", &script, "busctl"], sys)
            .with_path(bin.to_string_lossy().into_owned())
            .with_systemctl(&systemctl)
    }

    fn executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn calls(dir: &TempDir) -> Vec<String> {
        fs::read_to_string(dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                line.strip_prefix("call org.scx.Loader /org/scx/Loader ")
                    .unwrap_or(line)
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn a_call_to_scx_loader_that_gets_no_answer_is_sent_once_more() {
        let dir = TempDir::new("scx-lost");
        let mut knob = fake_scx(&dir);
        // busctl waits a few seconds, not its own 25: the daemon does nothing meanwhile
        knob.read();
        let options = fs::read_to_string(dir.path().join("options")).unwrap();
        assert_eq!(options.lines().next(), Some("--timeout=5 --json=short --"));
        // the call that wakes scx_loader is lost now and then (seen in about one of 40):
        // asked again, it answers
        fs::write(dir.path().join("calls"), "").unwrap();
        fs::write(dir.path().join("lose"), "1").unwrap();
        assert_eq!(knob.read().as_deref(), Some("none"));
        assert_eq!(calls(&dir).len(), 2, "{:?}", calls(&dir));
        knob.write("scx_lavd/gaming").unwrap();
        fs::write(dir.path().join("lose"), "1").unwrap();
        knob.write("none").unwrap();
        assert_eq!(knob.read().as_deref(), Some("none"));
        // no answer twice: that is what is said
        fs::write(dir.path().join("lose"), "2").unwrap();
        assert_eq!(
            knob.loader().unwrap_err(),
            ScxMissing::Loader("Call failed: Connection timed out".to_string())
        );
        // any other failure is not asked again
        fs::write(dir.path().join("calls"), "").unwrap();
        assert!(knob.write("scx_lavd/turbo").is_err());
        assert!(knob.call(SCX_LOADER.2, "Nonsense", &[]).is_err());
        assert_eq!(calls(&dir).len(), 1);
    }

    #[test]
    fn a_sched_ext_value_is_none_or_a_scheduler_with_its_mode_or_its_arguments() {
        for (text, value) in [
            ("none", ScxValue::None),
            (
                "scx_lavd/gaming",
                ScxValue::Mode("scx_lavd".to_string(), ScxMode::Gaming),
            ),
            (
                r#"scx_bpfland/["-m","all"]"#,
                ScxValue::Args(
                    "scx_bpfland".to_string(),
                    vec!["-m".to_string(), "all".to_string()],
                ),
            ),
        ] {
            assert_eq!(text.parse::<ScxValue>(), Ok(value.clone()), "{text}");
            assert_eq!(value.to_string(), text);
        }
        for wrong in [
            "",
            "scx_lavd",
            "scx_lavd/turbo",
            "/gaming",
            "scx_lavd/[1]",
            "unknown",
        ] {
            assert!(wrong.parse::<ScxValue>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn scx_loader_starts_switches_and_stops_the_scheduler_it_is_asked_for() {
        let dir = TempDir::new("scx-switch");
        let mut knob = fake_scx(&dir);
        // nothing runs: scx_loader says "unknown"
        assert_eq!(knob.read().as_deref(), Some("none"));
        knob.write("scx_lavd/gaming").unwrap();
        assert_eq!(knob.read().as_deref(), Some("scx_lavd/gaming"));
        knob.write("scx_bpfland/lowlatency").unwrap();
        assert_eq!(knob.read().as_deref(), Some("scx_bpfland/lowlatency"));
        knob.write("none").unwrap();
        assert_eq!(knob.read().as_deref(), Some("none"));
        let switches: Vec<String> = calls(&dir)
            .into_iter()
            .filter(|call| !call.contains("GetAll"))
            .collect();
        assert_eq!(
            switches,
            [
                "org.scx.Loader SwitchScheduler su scx_lavd 1",
                "org.scx.Loader SwitchScheduler su scx_bpfland 3",
                "org.scx.Loader StopScheduler",
            ]
        );
        assert!(
            !knob.enforce(),
            "set once; a choice made by hand while playing stays"
        );
    }

    #[test]
    fn a_scheduler_started_with_its_own_arguments_goes_back_with_them() {
        let dir = TempDir::new("scx-args");
        let mut knob = fake_scx(&dir);
        fs::write(dir.path().join("current"), "scx_bpfland").unwrap();
        fs::write(dir.path().join("args"), "-m\nall\n--slice-us\n500\n").unwrap();
        let before = knob.read().unwrap();
        assert_eq!(before, r#"scx_bpfland/["-m","all","--slice-us","500"]"#);
        knob.write("scx_lavd/auto").unwrap();
        knob.write(&before).unwrap();
        assert_eq!(knob.read().as_deref(), Some(before.as_str()));
        // the arguments begin with a dash: busctl must not take them for options of its own
        assert!(calls(&dir).iter().any(|call| call
            == "org.scx.Loader SwitchSchedulerWithArgs sas scx_bpfland 4 -m all --slice-us 500"));
    }

    /// The kernel runs `ops` as its sched_ext scheduler, below the `sys` of [`fake_scx`].
    fn attach(dir: &TempDir, ops: &str) {
        let sched_ext = dir.path().join("sys/kernel/sched_ext");
        fs::create_dir_all(sched_ext.join("root")).unwrap();
        fs::write(sched_ext.join("state"), "enabled\n").unwrap();
        fs::write(sched_ext.join("root/ops"), format!("{ops}\n")).unwrap();
    }

    #[test]
    fn while_scx_service_runs_nothing_is_switched_and_scx_loader_is_not_woken() {
        let dir = TempDir::new("scx-service");
        let mut knob = fake_scx(&dir);
        let systemd = dir.path().join("systemd");
        crate::units::tests::fake_unit(&systemd, SCX_SERVICE, "active");
        attach(&dir, "cosmos_1.1.5_x86_64_unknown_linux_gnu");
        assert_eq!(knob.service(), ScxService::Running);
        assert!(!knob.loader_installed());
        // no value at all, `none` and a forced one included: it is not GameCore's scheduler
        knob.set_forced(true);
        let managed = "schedulers are managed by scx.service (scxcli), GameCore switches them \
                       only through scx_loader";
        for value in ["scx_lavd/gaming", "none", r#"scx_bpfland/["-m","all"]"#] {
            assert_eq!(knob.offers(value), Err(managed.to_string()), "{value}");
        }
        assert_eq!(knob.read(), None);
        // scx_loader was not asked, so not woken; systemd was asked, and only asked
        assert_eq!(calls(&dir), Vec::<String>::new());
        let asked = crate::units::tests::calls(&systemd);
        assert!(!asked.is_empty() && asked.iter().all(|call| call.starts_with("show ")));

        // scx_loader installed too: two programs that start schedulers
        crate::units::tests::fake_unit(&systemd, "scx_loader.service", "inactive");
        let why = knob.offers("scx_lavd/gaming").unwrap_err();
        assert!(
            why.starts_with(
                "two programs start sched_ext schedulers here: scx.service runs one, and \
                 scx_loader is installed too"
            ),
            "{why}"
        );
        assert_eq!(calls(&dir), Vec::<String>::new());

        // scx.service stopped (scxcli stop): scx_loader switches again
        crate::units::tests::set_unit(&systemd, SCX_SERVICE, "active", "inactive");
        fs::write(dir.path().join("sys/kernel/sched_ext/state"), "disabled\n").unwrap();
        assert_eq!(knob.service(), ScxService::Stopped);
        assert_eq!(knob.offers("scx_lavd/gaming"), Ok(()));
        assert_eq!(knob.read().as_deref(), Some("none"));
    }

    #[test]
    fn a_scheduler_scx_loader_did_not_start_is_not_switched_against() {
        let dir = TempDir::new("scx-foreign");
        let mut knob = fake_scx(&dir);
        // started by hand: the kernel runs it, scx_loader knows nothing of it
        attach(&dir, "cosmos");
        assert_eq!(knob.attached().as_deref(), Some("scx_cosmos"));
        let foreign = "scx_cosmos is running (not started by GameCore), and not through \
                       scx_loader either (by hand, or by another tool): GameCore does not switch \
                       against it";
        for value in ["scx_lavd/gaming", "none"] {
            assert_eq!(knob.offers(value), Err(foreign.to_string()), "{value}");
        }
        // one scx_loader started is GameCore's to switch, as before
        fs::write(dir.path().join("current"), "scx_cosmos").unwrap();
        assert_eq!(knob.offers("scx_lavd/gaming"), Ok(()));
        // nothing attached: nothing in the way
        fs::write(dir.path().join("current"), "unknown").unwrap();
        fs::write(dir.path().join("sys/kernel/sched_ext/state"), "disabled\n").unwrap();
        assert_eq!(knob.offers("scx_lavd/gaming"), Ok(()));
    }

    #[test]
    fn only_a_scheduler_scx_loader_lists_is_offered() {
        let dir = TempDir::new("scx-offers");
        let mut knob = fake_scx(&dir);
        assert_eq!(
            knob.schedulers(),
            Some(vec![
                "scx_bpfland".to_string(),
                "scx_lavd".to_string(),
                "scx_rusty".to_string()
            ])
        );
        assert_eq!(knob.offers("scx_lavd/server"), Ok(()));
        assert_eq!(knob.offers("none"), Ok(()));
        assert_eq!(
            knob.offers("scx_cake/gaming"),
            Err(
                "scx_loader offers only scx_bpfland, scx_lavd, scx_rusty on this machine"
                    .to_string()
            )
        );
        // the modes scx_loader has arguments of its own for, per scheduler
        assert_eq!(knob.modes("scx_lavd"), Some(ScxMode::ALL.to_vec()));
        assert_eq!(knob.modes("scx_rusty"), Some(vec![ScxMode::Auto]));
    }

    #[test]
    fn without_sched_ext_in_the_kernel_or_without_scx_loader_there_is_no_setting() {
        let dir = TempDir::new("scx-kernel");
        let mut knob = fake_scx(&dir);
        fs::remove_dir(dir.path().join("sys/kernel/sched_ext")).unwrap();
        assert_eq!(knob.read(), None);
        assert_eq!(knob.loader().unwrap_err(), ScxMissing::Kernel);

        let missing_dir = TempDir::new("scx-missing");
        fs::create_dir_all(missing_dir.path().join("kernel/sched_ext")).unwrap();
        let mut missing = ScxKnob::with_command(
            &[
                "/bin/sh",
                "-c",
                "echo 'Call failed: The name is not activatable' >&2; exit 1",
                "busctl",
            ],
            missing_dir.path().to_path_buf(),
        );
        assert_eq!(missing.read(), None);
        assert_eq!(
            missing.loader().unwrap_err(),
            ScxMissing::Loader("Call failed: The name is not activatable".to_string())
        );
        let error = missing.write("none").unwrap_err().to_string();
        assert_eq!(
            error,
            "scx_loader: Call failed: The name is not activatable"
        );
        // where the list cannot be had the value is tried, and the refusal is the write's
        assert_eq!(missing.offers("scx_lavd/auto"), Ok(()));
    }

    #[test]
    fn a_scheduler_goes_back_to_none_when_none_ran_before_the_game() {
        let dir = TempDir::new("scx-tuner");
        let knobs: Vec<(String, Box<dyn Knob>)> =
            vec![(SCHED_EXT.to_string(), Box::new(fake_scx(&dir)))];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), false);
        tuner.apply(&wanted(&[(SCHED_EXT, "scx_lavd/gaming")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("current"))
                .unwrap()
                .trim(),
            "scx_lavd"
        );
        assert_eq!(
            tuner.changed()[SCHED_EXT],
            Changed {
                saved: "none".to_string(),
                set: "scx_lavd/gaming".to_string()
            }
        );
        // a scheduler scx_loader does not list is skipped, and what was set goes back
        tuner.apply(&wanted(&[(SCHED_EXT, "scx_cake/auto")]));
        assert_eq!(tuner.skipped()[SCHED_EXT].value, "scx_cake/auto");
        assert_eq!(
            fs::read_to_string(dir.path().join("current"))
                .unwrap()
                .trim(),
            "unknown"
        );
        tuner.apply(&wanted(&[(SCHED_EXT, "scx_lavd/gaming")]));
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("current"))
                .unwrap()
                .trim(),
            "unknown"
        );
        assert!(tuner.changed().is_empty());
    }

    #[test]
    fn a_mode_the_scheduler_has_not_in_scx_loader_is_set_as_auto() {
        let dir = TempDir::new("scx-instead");
        let mut knob = fake_scx(&dir);
        // the stand-in has modes for scx_lavd only
        let rusty = Some((
            "scx_rusty/auto".to_string(),
            "scx_rusty has no gaming mode in scx_loader, so it runs in auto".to_string(),
        ));
        assert_eq!(knob.instead("scx_rusty/gaming"), rusty);
        for value in [
            "scx_lavd/gaming",
            "scx_rusty/auto",
            "none",
            r#"scx_rusty/["-x"]"#,
        ] {
            assert_eq!(knob.instead(value), None, "{value}");
        }
        // where scx_loader cannot be asked the value is written as it is
        fs::remove_dir(dir.path().join("sys/kernel/sched_ext")).unwrap();
        let mut gone = ScxKnob::with_command(&["/nonexistent/busctl"], dir.path().join("sys"));
        assert_eq!(gone.instead("scx_rusty/gaming"), None);
    }

    #[test]
    fn a_wish_set_as_auto_is_told_and_the_value_before_goes_back_as_it_was() {
        let dir = TempDir::new("scx-instead-tuner");
        let knobs: Vec<(String, Box<dyn Knob>)> =
            vec![(SCHED_EXT.to_string(), Box::new(fake_scx(&dir)))];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), false);
        // started by hand before the game: scx_rusty in gaming, which scx_loader records
        // even without arguments of its own for it
        fs::write(dir.path().join("current"), "scx_rusty").unwrap();
        fs::write(dir.path().join("mode"), "1").unwrap();
        let wish = wanted(&[(SCHED_EXT, "scx_rusty/server")]);
        // what is said when the game starts knows it already
        tuner.probe(&wish);
        let said = "scx_rusty has no server mode in scx_loader, so it runs in auto";
        assert_eq!(
            tuner.not_written(&wish),
            BTreeMap::from([(SCHED_EXT.to_string(), said.to_string())])
        );
        tuner.apply(&wish);
        assert_eq!(
            tuner.changed()[SCHED_EXT],
            Changed {
                saved: "scx_rusty/gaming".to_string(),
                set: "scx_rusty/auto".to_string()
            }
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap().trim(),
            "0"
        );
        assert_eq!(tuner.not_written(&wish)[SCHED_EXT], said);
        // the next scans ask scx_loader nothing more
        let before = calls(&dir).len();
        tuner.apply(&wish);
        tuner.apply(&wish);
        assert_eq!(calls(&dir).len(), before);
        // the value before goes back as it was read, its mode included
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("current"))
                .unwrap()
                .trim(),
            "scx_rusty"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap().trim(),
            "1"
        );
        assert!(tuner.changed().is_empty());
        assert!(
            tuner.not_written(&wish).is_empty(),
            "nothing kept once unwanted"
        );
    }

    #[test]
    fn what_scx_loader_offers_is_read_for_each_new_wish_and_not_switched_under_a_game() {
        let dir = TempDir::new("scx-fresh-modes");
        let knobs: Vec<(String, Box<dyn Knob>)> =
            vec![(SCHED_EXT.to_string(), Box::new(fake_scx(&dir)))];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), false);
        let wish = wanted(&[(SCHED_EXT, "scx_rusty/gaming")]);
        tuner.probe(&wish);
        tuner.apply(&wish);
        assert_eq!(tuner.changed()[SCHED_EXT].set, "scx_rusty/auto");
        // scx_loader restarted with gaming arguments for scx_rusty while the game runs:
        // nothing is switched under it
        fs::write(
            dir.path().join("modes-scx_rusty"),
            r#"{"type":"au","data":[[0,1]]}"#,
        )
        .unwrap();
        let switches = |dir: &TempDir| {
            calls(dir)
                .iter()
                .filter(|call| call.contains("SwitchScheduler") || call.contains("StopScheduler"))
                .count()
        };
        let before = switches(&dir);
        tuner.probe(&wish);
        tuner.apply(&wish);
        assert_eq!(switches(&dir), before);
        assert_eq!(tuner.changed()[SCHED_EXT].set, "scx_rusty/auto");
        // the game ends; the next one with the same wish gets the mode scx_loader has now
        tuner.apply(&wanted(&[]));
        tuner.probe(&wish);
        assert!(tuner.not_written(&wish).is_empty());
        tuner.apply(&wish);
        assert_eq!(tuner.changed()[SCHED_EXT].set, "scx_rusty/gaming");
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap().trim(),
            "1"
        );
        // a scheduler that is gone from scx_loader's list is skipped, with the reason
        tuner.apply(&wanted(&[]));
        let cake = wanted(&[(SCHED_EXT, "scx_cake/auto")]);
        tuner.apply(&cake);
        assert!(tuner.skipped()[SCHED_EXT]
            .reason
            .starts_with("scx_loader offers only "));
    }

    #[test]
    fn only_a_scheduler_whose_program_is_where_scx_loader_looks_is_offered() {
        let dir = TempDir::new("scx-installed");
        let mut knob = fake_scx(&dir);
        // scx_loader runs the program by name, from the PATH of its unit: two directories,
        // scx_bpfland in neither, scx_rusty there but not executable
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        executable(&two.join("scx_lavd"));
        fs::write(one.join("scx_rusty"), "not a program").unwrap();
        knob = knob.with_path(format!("{}:{}", one.display(), two.display()));
        let installed = knob.installed(&[
            "scx_bpfland".to_string(),
            "scx_lavd".to_string(),
            "scx_rusty".to_string(),
        ]);
        assert_eq!(installed, ["scx_lavd"]);
        assert_eq!(knob.offers("scx_lavd/gaming"), Ok(()));
        assert_eq!(
            knob.offers("scx_bpfland/auto"),
            Err(
                "scx_bpfland is not installed (scx_loader offers only scx_lavd on this machine)"
                    .to_string()
            )
        );
        // not in scx_loader's list at all: what is offered, as before
        assert_eq!(
            knob.offers("scx_cake/auto"),
            Err("scx_loader offers only scx_lavd on this machine".to_string())
        );
        // force_settings: the detection may be wrong, the scheduler is handed to scx_loader
        knob.set_forced(true);
        assert_eq!(knob.offers("scx_bpfland/auto"), Ok(()));
        // ... but not one scx_loader would refuse by name
        assert!(knob.offers("scx_cake/auto").is_err());
    }

    #[test]
    fn the_path_of_scx_loader_is_read_from_its_unit_and_only_the_path() {
        assert_eq!(
            unit_path("LOCALE_ARCHIVE=/x/locale PATH=/a/bin:/b/bin TZDIR=/zone"),
            Some("/a/bin:/b/bin".to_string())
        );
        assert_eq!(
            unit_path("\"PATH=/a b/bin:/c\" OTHER=1"),
            Some("/a b/bin:/c".to_string())
        );
        // no PATH in the unit, no unit: systemd's own
        assert_eq!(unit_path("LANG=C"), None);
        assert_eq!(unit_path(""), None);
        assert!(SYSTEMD_PATH.split(':').any(|dir| dir == "/usr/bin"));
    }

    #[test]
    fn a_forced_setting_reaches_its_knob() {
        use std::cell::Cell;
        use std::rc::Rc;
        struct Told(Rc<Cell<Option<bool>>>);
        impl Knob for Told {
            fn read(&mut self) -> Option<String> {
                None
            }
            fn write(&mut self, _: &str) -> io::Result<()> {
                Ok(())
            }
            fn set_forced(&mut self, forced: bool) {
                self.0.set(Some(forced));
            }
        }
        let told = Rc::new(Cell::new(None));
        let knobs: Vec<(String, Box<dyn Knob>)> =
            vec![(SCHED_EXT.to_string(), Box::new(Told(told.clone())))];
        let mut tuner = Tuner::new(knobs, None, false);
        tuner.force(&[SCHED_EXT.to_string()].into());
        assert_eq!(told.get(), Some(true));
        tuner.force(&BTreeSet::new());
        assert_eq!(told.get(), Some(false));
    }
}
