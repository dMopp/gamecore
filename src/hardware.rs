//! What CPU this machine has, and which settings make sense on it.
//!
//! A setting is not just there or missing: it is applicable, applicable without any effect, or
//! not applicable, each with the reason in one sentence. `gamecore hardware` shows the result,
//! and it serialises with stable field names for the socket and the UI, which should only offer
//! what fits the machine.
//!
//! Everything is read from files below /sys and /proc. Both roots can point at a copied or
//! hand-made tree (`tests/fixtures/hardware`), which is how CPUs nobody here owns are tested.
//! The rules and their sources in the kernel are in `docs/hardware.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::knobs::{
    Knob, PowerProfileKnob, ScxKnob, ScxService, GOVERNOR_ONLY, IDLE_INHIBITOR, POWER_PROFILE,
    SCHED_EXT, SPLIT_LOCK, X3D_MODE,
};
use crate::profile::{PowerProfile, ScxMode};
use crate::tasks::{CoreSets, CpuList, IO_PRIORITY, NICE, PIN_CORES};
use crate::weight::CPU_WEIGHT;

/// Pausing systemd units (the free settings of the table `units`): whether systemd can freeze
/// and stop them here. Not a knob of its own; every unit is one.
pub const UNITS: &str = "units";

/// The kernel release that brought the driver `amd_x3d_vcache`
/// (Documentation/ABI/testing/sysfs-bus-platform-drivers-amd_x3d_vcache: "KernelVersion: 6.13").
const X3D_DRIVER_SINCE: (u32, u32) = (6, 13);
/// The ACPI device the driver binds to (`amd_x3d_acpi_ids` in drivers/platform/x86/amd/x3d_vcache.c).
const X3D_ACPI_ID: &str = "AMDI0101";

/// Where /sys and /proc are.
pub struct Roots {
    pub sys: PathBuf,
    pub proc: PathBuf,
}

impl Roots {
    pub fn system() -> Roots {
        Roots::under(Path::new("/"))
    }

    /// A tree that holds `sys/` and `proc/`, such as a test fixture.
    pub fn under(root: &Path) -> Roots {
        Roots {
            sys: root.join("sys"),
            proc: root.join("proc"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hardware {
    pub cpu: Cpu,
    /// By the name of the setting, as in `gamecore status`.
    pub settings: BTreeMap<String, Setting>,
    /// Mains or battery, on a machine with a battery; None on one without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<Power>,
    /// The free settings of the configuration that cannot be used here, by name, with why:
    /// no such file, no write permission, or a capability or namespace the service lacks.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub free: BTreeMap<String, String>,
    /// A running ananicy-cpp, which sets some of GameCore's settings itself; None: none runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ananicy: Option<AnanicyInfo>,
}

/// What `gamecore hardware` says about a running ananicy-cpp (docs/ananicy.md).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnanicyInfo {
    /// `ananicy-cpp`, or `ananicy` (the older one in Python).
    pub program: String,
    pub pid: u32,
    /// Its configuration directory.
    pub dir: String,
    /// How many rules for programs it has, and the lines that are no valid rule.
    pub rules: usize,
    pub broken: usize,
    /// The `x3d_mode` it sets when it starts; None: it leaves the mode alone (`auto`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x3d_mode: Option<String>,
    /// Per game profile of the configuration that its rules name (program names only), the
    /// settings GameCore leaves to it there, each with why.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub games: BTreeMap<String, BTreeMap<String, String>>,
    /// What its rules set on this machine, by its key (`nice`, `sched` …), each with a rule
    /// that does: "for wineserver (rule in …)".
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sets: BTreeMap<String, String>,
    /// The schedulers scx_loader offers that are not started while it runs, each with why: its
    /// rules set what they read (`schedlock::blocked_by`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub schedulers: BTreeMap<String, String>,
}

impl AnanicyInfo {
    pub fn of(ananicy: &crate::ananicy::Ananicy) -> AnanicyInfo {
        AnanicyInfo {
            program: ananicy.program.clone(),
            pid: ananicy.pid,
            dir: ananicy.dir.display().to_string(),
            rules: ananicy.rules.len(),
            broken: ananicy.rules.broken.len(),
            x3d_mode: ananicy.x3d_mode.clone(),
            games: BTreeMap::new(),
            sets: ananicy.sets.clone(),
            schedulers: BTreeMap::new(),
        }
    }
}

impl Hardware {
    /// Note for every game profile of `config` (by program name) what ananicy-cpp's rule
    /// for that name takes over. A Steam AppId is no program name and is left out.
    pub fn ananicy_games(&mut self, ananicy: Option<&crate::ananicy::Ananicy>, keys: &[String]) {
        let (Some(info), Some(ananicy)) = (&mut self.ananicy, ananicy) else {
            return;
        };
        info.games = keys
            .iter()
            .filter(|key| !crate::config::is_appid(key))
            .filter_map(|key| {
                let rule = ananicy.rules.named([key.as_str()]).into_iter().next()?;
                let held = ananicy.held(&rule.name);
                (!held.is_empty()).then(|| (key.clone(), held))
            })
            .collect();
        self.ananicy_schedulers();
    }

    /// Note which of the schedulers scx_loader offers a running ananicy-cpp keeps from being
    /// started.
    pub fn ananicy_schedulers(&mut self) {
        let offered = self
            .settings
            .get(crate::knobs::SCHED_EXT)
            .and_then(|setting| setting.values.clone())
            .unwrap_or_default();
        let Some(info) = &mut self.ananicy else {
            return;
        };
        info.schedulers = offered
            .iter()
            .filter(|name| name.starts_with("scx_"))
            .filter_map(|name| {
                let why = crate::schedlock::blocked_by(name, &info.program, &info.sets)?;
                Some((name.clone(), why))
            })
            .collect();
    }
}

/// Where a machine with a battery takes its power from (`/sys/class/power_supply`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Power {
    pub on_battery: bool,
    pub batteries: Vec<Battery>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Battery {
    /// As the kernel names it, e.g. "BAT0".
    pub name: String,
    /// Charge in percent, where the battery says.
    pub capacity: Option<u8>,
    /// "Charging", "Discharging", "Not charging", "Full" or "Unknown".
    pub status: Option<String>,
}

impl Power {
    /// "on battery (BAT0 47 %)".
    pub fn describe(&self) -> String {
        let batteries: Vec<String> = self
            .batteries
            .iter()
            .map(|battery| match battery.capacity {
                Some(capacity) => format!("{} {capacity} %", battery.name),
                None => battery.name.clone(),
            })
            .collect();
        let source = if self.on_battery {
            "on battery"
        } else {
            "on AC"
        };
        format!("{source} ({})", batteries.join(", "))
    }
}

/// The power supplies below `sys` (kernel ABI: sysfs-class-power). None without a battery of
/// the machine itself; a battery with `scope` "Device" belongs to a mouse or a headset. On
/// battery: no mains or USB supply is online, and where none is listed, a battery discharges.
pub fn power_supply(sys: &Path) -> Option<Power> {
    let class = sys.join("class/power_supply");
    let read = |name: &str, file: &str| read_trimmed(class.join(name).join(file));
    let mut batteries = Vec::new();
    let mut supplies = Vec::new();
    for name in entries(&class) {
        match read(&name, "type").as_deref() {
            Some("Battery") if read(&name, "scope").as_deref() != Some("Device") => {
                batteries.push(Battery {
                    capacity: read(&name, "capacity").and_then(|c| c.parse().ok()),
                    status: read(&name, "status"),
                    name,
                });
            }
            Some("Mains" | "USB") => supplies.push(read(&name, "online").as_deref() == Some("1")),
            _ => {}
        }
    }
    if batteries.is_empty() {
        return None;
    }
    batteries.sort_by(|a, b| a.name.cmp(&b.name));
    let on_battery = if supplies.is_empty() {
        batteries
            .iter()
            .any(|battery| battery.status.as_deref() == Some("Discharging"))
    } else {
        !supplies.contains(&true)
    };
    Some(Power {
        on_battery,
        batteries,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cpu {
    pub vendor: String,
    pub model_name: String,
    pub family: Option<u32>,
    pub model: Option<u32>,
    pub logical_cpus: usize,
    /// Kernel release, e.g. "6.13.2".
    pub kernel: String,
    /// The L3 caches and the CPUs sharing each, in CPU order.
    pub l3_caches: Vec<L3Cache>,
    pub x3d: X3d,
    /// Set on a processor with performance and efficiency cores.
    pub hybrid: Option<Hybrid>,
    /// CPU flag `split_lock_detect`: split locks raise #AC, which the kernel answers by slowing
    /// the program down.
    pub split_lock_detect: bool,
    /// CPU flag `bus_lock_detect`: bus locks raise #DB, which the kernel only warns about.
    pub bus_lock_detect: bool,
    /// The CPUs that are online, as the kernel lists them; empty where that cannot be read.
    pub online: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct L3Cache {
    /// CPU list as the kernel writes it, e.g. "0-7,16-23".
    pub cpus: String,
    pub size_kb: u64,
}

/// AMD 3D V-Cache, judged by the name of the processor and the sizes of its L3 caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum X3d {
    /// Not an X3D processor.
    None,
    /// Every L3 cache has the same size: all cores have the large cache.
    AllCores,
    /// L3 caches of different sizes: only part of the cores have the large cache.
    SomeCores,
    /// An X3D processor by name whose cache layout cannot be read.
    Unknown,
}

/// The CPUs of each core type, as the kernel lists them for its `cpu_core`, `cpu_atom` and
/// `cpu_lowpower` PMUs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hybrid {
    pub performance_cpus: String,
    pub efficiency_cpus: String,
    pub low_power_cpus: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Can be set and does something.
    Applicable,
    /// Can be set, but changes nothing on this machine.
    NoEffect,
    /// Cannot be set here.
    NotApplicable,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Applicable => "applicable",
            State::NoEffect => "no effect",
            State::NotApplicable => "not applicable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    pub state: State,
    /// Why, in one sentence.
    pub reason: String,
    /// What the user can do about it, where there is something to do.
    pub hint: Option<String>,
    /// The key in a profile that drives this setting.
    pub profile_key: String,
    /// The configuration lists the setting in `force_settings`. With `no_effect` it is then
    /// written anyway; with `not_applicable` there is nothing to force.
    pub forced: bool,
    /// For a setting with a choice that depends on the machine (the power profile): the
    /// values that can be set here, strongest first. "keep" is always possible and not
    /// listed. None: the setting has no such choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    /// For the sched_ext scheduler: per scheduler of `values`, the modes scx_loader has
    /// arguments of its own for (`SchedulerModes`; auto is always among them). In any other
    /// mode the scheduler runs with its own defaults, as in auto. None: no such list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modes: Option<BTreeMap<String, Vec<String>>>,
    /// For the sched_ext scheduler: the schedulers scx_loader lists whose program it would not
    /// find (not in the PATH of its unit). They are not offered. None: no such list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_installed: Option<Vec<String>>,
    /// For `pin_cores`: the CPUs each named choice of `values` stands for on this machine
    /// (`"cache"`: `"0-7,16-23"`). None: no such list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sets: Option<BTreeMap<String, String>>,
}

/// What scx_loader offers: the schedulers it lists (`SupportedSchedulers`) whose program it
/// finds, per scheduler the modes it has arguments of its own for (`SchedulerModes`), and the
/// listed ones whose program is not installed where it looks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScxOffer {
    pub schedulers: Vec<String>,
    pub modes: BTreeMap<String, Vec<String>>,
    pub not_installed: Vec<String>,
}

/// What GameCore finds of the programs that start sched_ext schedulers: what scx_loader
/// offers, and scx.service (scx's own unit, which scxcli and scxtui manage).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScxLook {
    /// What scx_loader offers; None: it does not answer, or was not asked because
    /// scx.service runs.
    pub offer: Option<ScxOffer>,
    pub service: ScxService,
    /// scx_loader is installed (systemd knows its unit); asked only while scx.service runs.
    pub loader: bool,
    /// scx_loader ran before GameCore asked it (asked of systemd first): else the question
    /// started it through the bus, and it counts as available, not running.
    pub loader_ran: bool,
}

impl From<Option<ScxOffer>> for ScxLook {
    /// scx_loader's offer, without scx.service.
    fn from(offer: Option<ScxOffer>) -> ScxLook {
        ScxLook {
            offer,
            ..ScxLook::default()
        }
    }
}

impl Setting {
    fn new(profile_key: &str, state: State, reason: impl Into<String>) -> Setting {
        Setting {
            state,
            reason: reason.into(),
            hint: None,
            profile_key: profile_key.to_string(),
            forced: false,
            values: None,
            modes: None,
            not_installed: None,
            sets: None,
        }
    }

    fn values(mut self, values: &[&str]) -> Setting {
        self.values = Some(values.iter().map(|value| value.to_string()).collect());
        self
    }

    fn hint(mut self, hint: impl Into<String>) -> Setting {
        self.hint = Some(hint.into());
        self
    }

    /// Is the setting written on this machine when a profile asks for it?
    pub fn written(&self) -> bool {
        match self.state {
            State::Applicable => true,
            State::NoEffect => self.forced,
            State::NotApplicable => false,
        }
    }

    /// The state in words, with what `force_settings` makes of it.
    pub fn standing(&self) -> String {
        match (self.state, self.forced) {
            (State::NoEffect, true) => {
                "no effect on this machine, but written anyway (force_settings)".to_string()
            }
            (State::NotApplicable, true) => {
                "not applicable on this machine and cannot be forced (force_settings)".to_string()
            }
            (state, _) => format!("{} on this machine", state.label()),
        }
    }

    /// Reason and, if there is one, what to do: for a log line or a status line.
    pub fn explain(&self) -> String {
        match &self.hint {
            Some(hint) => format!("{}; {hint}", self.reason),
            None => self.reason.clone(),
        }
    }
}

/// This machine, including what power-profiles-daemon answers.
pub fn detect_system() -> Hardware {
    let mut daemon = PowerProfileKnob::default();
    // a daemon that answers but does not say which profiles it has: assume the usual three
    let profiles = daemon.read().map(|_| {
        daemon
            .profiles()
            .unwrap_or_else(|| PowerProfile::NAMES.map(String::from).to_vec())
    });
    let roots = Roots::system();
    let mut found = detect_found(&roots, profiles, scx_look());
    let logind = crate::idle::logind_idle_action(&["busctl", "--system"]);
    found.settings.insert(
        IDLE_INHIBITOR.to_string(),
        idle_setting(&roots, Some(logind), true),
    );
    found
}

/// What starts sched_ext schedulers on this machine right now: scx.service, and what
/// scx_loader offers. While scx.service runs scx_loader is not asked, so that it is not woken:
/// GameCore switches nothing then.
pub fn scx_look() -> ScxLook {
    let mut scx = ScxKnob::default();
    let service = scx.service();
    if service == ScxService::Running {
        return ScxLook {
            offer: None,
            service,
            loader: scx.loader_installed(),
            loader_ran: false,
        };
    }
    // before the question on the bus, which starts it where it sleeps
    let loader_ran = scx.loader_runs();
    ScxLook {
        offer: scx_offer(&mut scx),
        service,
        loader: false,
        loader_ran,
    }
}

/// What scx_loader offers on this machine right now, read from it and from the PATH of its
/// unit; None: it does not answer on the system bus.
fn scx_offer(scx: &mut ScxKnob) -> Option<ScxOffer> {
    scx.loader().ok().map(|loader| {
        let installed = scx.installed(&loader.schedulers);
        let not_installed = loader
            .schedulers
            .iter()
            .filter(|name| !installed.contains(name))
            .cloned()
            .collect();
        let modes = installed
            .iter()
            .filter_map(|name| {
                let modes = scx.modes(name)?;
                Some((
                    name.clone(),
                    modes.iter().map(|m| m.key().to_string()).collect(),
                ))
            })
            .collect();
        ScxOffer {
            schedulers: installed,
            modes,
            not_installed,
        }
    })
}

/// Reads what starts sched_ext schedulers (`scx_look` on this machine).
pub type LookScx = Box<dyn FnMut() -> ScxLook>;

/// The sched_ext setting of a [`Hardware`] read again where it is older than [`ScxFresh::MAX_AGE`]:
/// what scx_loader offers changes without the daemon being told (scx_loader restarted with
/// another configuration, schedulers installed), and the socket answers with the offer of now.
/// A few seconds old is fresh enough, so that a window that asks again and again does not
/// ask scx_loader each time.
pub struct ScxFresh {
    /// When the offer at hand was read; None: never, read it at the next look.
    read: Option<std::time::Instant>,
    /// How it is read, and where /sys is; None: never again (the offer stays as it is).
    look: Option<(LookScx, Roots)>,
}

impl ScxFresh {
    pub const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(5);

    /// This machine's scx_loader; the hardware at hand was just read.
    pub fn system(now: std::time::Instant) -> ScxFresh {
        ScxFresh {
            read: Some(now),
            look: Some((Box::new(scx_look), Roots::system())),
        }
    }

    /// An offer that never changes (tests).
    #[cfg(test)]
    pub fn never() -> ScxFresh {
        ScxFresh {
            read: None,
            look: None,
        }
    }

    /// Read by `look`, below `roots` (tests); the first look reads.
    #[cfg(test)]
    pub fn with(look: LookScx, roots: Roots) -> ScxFresh {
        ScxFresh {
            read: None,
            look: Some((look, roots)),
        }
    }

    /// Read again at the next look (tests).
    #[cfg(test)]
    pub fn expire(&mut self) {
        self.read = None;
    }

    /// The whole hardware was just read.
    pub fn seen(&mut self, now: std::time::Instant) {
        self.read = Some(now);
    }

    /// `hardware` with the offer of now: read again where the one at hand is older than
    /// `MAX_AGE`. What the configuration forces stays. Returns what changed, for the log.
    pub fn refresh(&mut self, hardware: &mut Hardware, now: std::time::Instant) -> Vec<String> {
        let Some((look, roots)) = &mut self.look else {
            return Vec::new();
        };
        if self
            .read
            .is_some_and(|read| now.saturating_duration_since(read) < Self::MAX_AGE)
        {
            return Vec::new();
        }
        self.read = Some(now);
        let mut setting = scx_setting(roots, &look());
        let before = hardware.clone();
        if let Some(old) = hardware.settings.get(SCHED_EXT) {
            setting.forced = old.forced;
        }
        let offer = |setting: Option<&Setting>| {
            setting.map(|setting| (setting.values.clone(), setting.modes.clone()))
        };
        let changed = offer(before.settings.get(SCHED_EXT)) != offer(Some(&setting));
        hardware.settings.insert(SCHED_EXT.to_string(), setting);
        let mut changes = hardware.changes_since(&before);
        if changed && changes.is_empty() {
            changes.push(format!(
                "{SCHED_EXT}: scx_loader offers now {}",
                scx_offered(&hardware.settings[SCHED_EXT])
            ));
        }
        changes
    }
}

/// The schedulers of the sched_ext setting with their modes besides auto, for the log:
/// `scx_lavd (gaming, powersave), scx_rusty`.
fn scx_offered(setting: &Setting) -> String {
    let modes = setting.modes.clone().unwrap_or_default();
    let names: Vec<String> = setting
        .values
        .iter()
        .flatten()
        .map(|name| {
            let own: Vec<&str> = modes
                .get(name)
                .into_iter()
                .flatten()
                .map(String::as_str)
                .filter(|mode| *mode != "auto")
                .collect();
            if own.is_empty() {
                name.clone()
            } else {
                format!("{name} ({})", own.join(", "))
            }
        })
        .collect();
    if names.is_empty() {
        "nothing".to_string()
    } else {
        names.join(", ")
    }
}

/// The machine below `roots`. `power_profiles`: the profiles power-profiles-daemon offers
/// (its property `Profiles`); None: it does not answer on the bus. scx_loader counts as not
/// answering.
pub fn detect(roots: &Roots, power_profiles: Option<Vec<String>>) -> Hardware {
    detect_with(roots, power_profiles, None)
}

/// Like [`detect`], with what scx_loader offers; None: it does not answer on the bus.
pub fn detect_with(
    roots: &Roots,
    power_profiles: Option<Vec<String>>,
    scx: Option<ScxOffer>,
) -> Hardware {
    detect_found(roots, power_profiles, scx.into())
}

/// Like [`detect`], with what starts sched_ext schedulers.
pub fn detect_found(roots: &Roots, power_profiles: Option<Vec<String>>, scx: ScxLook) -> Hardware {
    detect_asking(roots, power_profiles, scx, true)
}

/// A captured tree (`--root`): its files, and nothing from the bus, which belongs to the
/// machine this runs on. What depends on a service there says that it was not asked.
pub fn detect_tree(roots: &Roots) -> Hardware {
    detect_asking(roots, None, ScxLook::default(), false)
}

fn detect_asking(
    roots: &Roots,
    power_profiles: Option<Vec<String>>,
    scx: ScxLook,
    asked: bool,
) -> Hardware {
    let cpu = read_cpu(roots);
    let mut settings = BTreeMap::new();
    settings.insert(X3D_MODE.to_string(), x3d_setting(roots, &cpu));
    settings.insert(SPLIT_LOCK.to_string(), split_lock_setting(roots, &cpu));
    let mut power = power_setting(roots, power_profiles);
    let mut scx = scx_setting(roots, &scx);
    if !asked {
        not_asked(&mut power, "power-profiles-daemon");
        not_asked(&mut scx, "scx_loader");
    }
    settings.insert(POWER_PROFILE.to_string(), power);
    settings.insert(SCHED_EXT.to_string(), scx);
    settings.insert(IDLE_INHIBITOR.to_string(), idle_setting(roots, None, asked));
    settings.insert(UNITS.to_string(), units_setting(roots));
    settings.insert(NICE.to_string(), nice_setting(roots));
    settings.insert(IO_PRIORITY.to_string(), io_setting(roots));
    settings.insert(CPU_WEIGHT.to_string(), weight_setting(roots));
    let etc = roots
        .proc
        .parent()
        .map_or_else(|| PathBuf::from("/etc"), |root| root.join("etc"));
    let mut hardware = Hardware {
        cpu,
        settings,
        power: power_supply(&roots.sys),
        free: BTreeMap::new(),
        ananicy: crate::ananicy::find(&roots.proc, &etc)
            .as_ref()
            .map(AnanicyInfo::of),
    };
    let pin = pin_setting(&hardware.core_sets());
    hardware.settings.insert(PIN_CORES.to_string(), pin);
    hardware.ananicy_schedulers();
    hardware
}

/// The reason of a setting found without asking `service` on the bus: where it says that the
/// service is not there, it says instead that nobody asked.
fn not_asked(setting: &mut Setting, service: &str) {
    let unasked = format!("{service} is not asked for a captured tree");
    let reason = &setting.reason;
    setting.reason = if reason == GOVERNOR_ONLY {
        format!(
            "{unasked}; without it the CPU governor is switched, and that can only do \
             \"performance\""
        )
    } else if reason == &format!("{service} does not answer on the system bus") {
        unasked
    } else if let Some(rest) = reason.strip_prefix(&format!("no {service}, and ")) {
        format!("{unasked}, and {rest}")
    } else if reason == &format!("neither {service} nor a CPU frequency driver is there") {
        format!("{unasked}, and there is no CPU frequency driver")
    } else {
        return;
    };
}

/// logind's idle inhibitor: whether the idle services running now honour it
/// (`idle::judge`). `logind`: None where the bus was not asked; Some(None) where logind does
/// not answer, which leaves nobody to hold the lock. `live`: false for a captured tree, whose
/// users are not this machine's.
fn idle_setting(roots: &Roots, logind: Option<Option<String>>, live: bool) -> Setting {
    let setting = |state, reason: &str| Setting::new("inhibit_idle", state, reason);
    if let Some(None) = logind {
        return setting(
            State::NotApplicable,
            "systemd-logind does not answer on the system bus; it is what holds the inhibitor",
        );
    }
    let home = |uid| {
        live.then(|| crate::user::lookup(uid).map(|user| user.home))
            .flatten()
    };
    let found = crate::idle::services(&roots.proc, &home);
    let (state, reason, hint) = crate::idle::judge(&found, logind.flatten().as_deref());
    if !live && found.is_empty() {
        let reason = "the idle services of the sessions and systemd-logind are not asked for a \
                      captured tree";
        return setting(state, reason);
    }
    let mut setting = setting(state, &reason);
    setting.hint = hint;
    setting
}

/// Pausing units: systemd has to be the service manager, and freezing needs cgroup v2.
fn units_setting(roots: &Roots) -> Setting {
    // a captured tree without process 1 cannot tell; the service runs under systemd
    let systemd = read_trimmed(roots.proc.join("1/comm")).is_none_or(|comm| comm == "systemd");
    let (freezes, reason) = crate::units::freezing(&roots.sys, systemd);
    let state = if systemd {
        State::Applicable
    } else {
        State::NotApplicable
    };
    let setting = Setting::new(UNITS, state, reason);
    if systemd && !freezes {
        setting.hint(
            "use \"stopped\" for units, or boot with the unified hierarchy \
             (systemd.unified_cgroup_hierarchy=1)",
        )
    } else {
        setting
    }
}

/// Who asks for a setting when no profile does, as `gamecore check` names it.
pub const BUILT_IN: &str = "the built-in default";

impl Hardware {
    /// The CPU sets `pin_cores` can name on this machine: the cores with the larger L3 cache
    /// where the caches differ in size (whoever made the processor), the performance cores of
    /// a hybrid processor, and the CPUs that are online.
    pub fn core_sets(&self) -> CoreSets {
        let caches = &self.cpu.l3_caches;
        let cache = match caches.iter().map(|cache| cache.size_kb).max() {
            None => Err("the L3 caches of this machine cannot be read".to_string()),
            Some(_) if caches.iter().all(|c| c.size_kb == caches[0].size_kb) => Err(
                "every L3 cache of this processor has the same size, so no core has a larger one"
                    .to_string(),
            ),
            Some(largest) => Ok(CpuList::union(
                caches
                    .iter()
                    .filter(|cache| cache.size_kb == largest)
                    .filter_map(|cache| cache.cpus.parse().ok()),
            )),
        };
        let performance = match &self.cpu.hybrid {
            Some(hybrid) => hybrid
                .performance_cpus
                .parse()
                .map_err(|error| format!("the list of performance cores cannot be read: {error}")),
            None => Err("this processor has no performance and efficiency cores".to_string()),
        };
        CoreSets {
            cache,
            performance,
            online: self.cpu.online.parse().ok(),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The settings that are there but do nothing on this machine. The daemon does not write
    /// them. (A setting that is not applicable needs no such list: it cannot be read, and what
    /// cannot be read is skipped anyway - and picked up as soon as it appears.)
    ///
    /// The idle inhibitor is not among them: whether it does anything depends on the idle
    /// service of the user's session, which its knob looks at when a game starts to want it.
    pub fn without_effect(&self) -> BTreeSet<String> {
        self.settings
            .iter()
            .filter(|(name, _)| name.as_str() != IDLE_INHIBITOR)
            .filter(|(_, setting)| setting.state == State::NoEffect && !setting.written())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The settings the configuration forces, by the name of the setting (as the knobs have
    /// it), after [`Hardware::force`].
    pub fn forced_settings(&self) -> BTreeSet<String> {
        self.settings
            .iter()
            .filter(|(_, setting)| setting.forced)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Note which settings the configuration forces (`force_settings`, the names profiles use).
    pub fn force(&mut self, profile_keys: &BTreeSet<String>) {
        for setting in self.settings.values_mut() {
            setting.forced = profile_keys.contains(&setting.profile_key);
        }
    }

    /// One line for every setting that cannot be set here or does nothing, for the log. The
    /// flag marks a warning: a setting that is to be forced but cannot be.
    pub fn remarks(&self) -> Vec<(bool, String)> {
        self.settings
            .iter()
            .filter(|(_, setting)| setting.state != State::Applicable)
            .map(|(name, setting)| {
                (
                    setting.forced && setting.state == State::NotApplicable,
                    format!("{name}: {}: {}", setting.standing(), setting.explain()),
                )
            })
            .collect()
    }

    /// One line for every setting whose state is not what it was in `before`, for the log
    /// after the hardware was looked at again.
    pub fn changes_since(&self, before: &Hardware) -> Vec<String> {
        self.settings
            .iter()
            .filter(|(name, setting)| {
                before.settings.get(*name).map(Setting::standing) != Some(setting.standing())
            })
            .map(|(name, setting)| {
                format!("{name}: now {}: {}", setting.standing(), setting.explain())
            })
            .collect()
    }

    /// For the terminal.
    pub fn describe(&self) -> String {
        let cpu = &self.cpu;
        let number = |n: Option<u32>| n.map_or("?".to_string(), |n| n.to_string());
        let mut out = format!(
            "CPU:      {} ({}, family {} model {}), {} logical CPUs\nKernel:   {}\n",
            cpu.model_name,
            cpu.vendor,
            number(cpu.family),
            number(cpu.model),
            cpu.logical_cpus,
            cpu.kernel
        );
        for (index, cache) in cpu.l3_caches.iter().enumerate() {
            let label = if index == 0 { "L3 cache:" } else { "" };
            out.push_str(&format!(
                "{label:<9} {} KiB on CPUs {}\n",
                cache.size_kb, cache.cpus
            ));
        }
        out.push_str(&format!(
            "X3D:      {}\n",
            match cpu.x3d {
                X3d::None => "no",
                X3d::AllCores => "yes, every core has the large cache",
                X3d::SomeCores => "yes, only part of the cores have the large cache",
                X3d::Unknown => "yes by name, cache layout unreadable",
            }
        ));
        match &cpu.hybrid {
            None => out.push_str("Hybrid:   no\n"),
            Some(hybrid) => {
                out.push_str(&format!(
                    "Hybrid:   performance cores on CPUs {}, efficiency cores on CPUs {}",
                    hybrid.performance_cpus, hybrid.efficiency_cpus
                ));
                if let Some(low) = &hybrid.low_power_cpus {
                    out.push_str(&format!(", low-power cores on CPUs {low}"));
                }
                out.push('\n');
            }
        }
        if let Some(power) = &self.power {
            out.push_str(&format!("Power:    {}\n", power.describe()));
        }
        if let Some(ananicy) = &self.ananicy {
            out.push_str(&format!(
                "Ananicy:  {} runs (pid {}), {} in {}: what they set for a process (nice, \
                 io_priority, cpu_weight, pin_cores) GameCore leaves to it\n",
                ananicy.program,
                ananicy.pid,
                crate::ananicy::rules_text(ananicy.rules),
                ananicy.dir
            ));
            for (game, held) in &ananicy.games {
                let names: Vec<&str> = held.keys().map(String::as_str).collect();
                out.push_str(&format!("          for {game}: {}\n", names.join(", ")));
            }
            if let Some(mode) = &ananicy.x3d_mode {
                out.push_str(&format!(
                    "          it sets x3d_mode = {mode} when it starts; GameCore switches the mode \
                     per game on top\n"
                ));
            }
            if !ananicy.schedulers.is_empty() {
                let names: Vec<&str> = ananicy.schedulers.keys().map(String::as_str).collect();
                out.push_str(&format!(
                    "          sched_ext schedulers not started while it runs (its rules set what \
                     they read): {}\n",
                    names.join(", ")
                ));
            }
            out.push_str(
                "          advice: turn it off - sudo systemctl disable --now ananicy-cpp \
                 (NixOS: services.ananicy.enable = false;), docs/ananicy.md\n",
            );
        }
        out.push_str("\nSettings:\n");
        for (name, setting) in &self.settings {
            out.push_str(&format!(
                "  {name:<22} {:<15} {}\n",
                setting.state.label(),
                setting.reason
            ));
            if let Some(hint) = &setting.hint {
                out.push_str(&format!("  {:<22} {:<15} -> {hint}\n", "", ""));
            }
            if let Some(values) = setting.values.as_ref().filter(|list| !list.is_empty()) {
                out.push_str(&format!(
                    "  {:<22} {:<15} -> offers: {}\n",
                    "",
                    "",
                    values.join(", ")
                ));
            }
            for (name, cpus) in setting.sets.iter().flatten() {
                out.push_str(&format!("  {:<22} {:<15} -> {name}: CPUs {cpus}\n", "", ""));
            }
            let own: Vec<String> = setting
                .modes
                .iter()
                .flatten()
                .filter_map(|(scheduler, modes)| {
                    let modes: Vec<&str> = modes
                        .iter()
                        .map(String::as_str)
                        .filter(|mode| *mode != "auto")
                        .collect();
                    (!modes.is_empty()).then(|| format!("{scheduler}: {}", modes.join(", ")))
                })
                .collect();
            if !own.is_empty() {
                out.push_str(&format!(
                    "  {:<22} {:<15} -> modes with arguments of their own: {}\n",
                    "",
                    "",
                    own.join("; ")
                ));
            }
            if let Some(missing) = setting
                .not_installed
                .as_ref()
                .filter(|list| !list.is_empty())
            {
                out.push_str(&format!(
                    "  {:<22} {:<15} -> not installed, not offered: {}\n",
                    "",
                    "",
                    missing.join(", ")
                ));
            }
            let forcing = match (setting.forced, setting.state) {
                (true, State::NoEffect) => "listed in force_settings: written anyway",
                (true, State::NotApplicable) => {
                    "listed in force_settings, but a setting the machine does not have cannot be forced"
                }
                _ => continue,
            };
            out.push_str(&format!("  {:<22} {:<15} -> {forcing}\n", "", ""));
        }
        if !self.free.is_empty() {
            out.push_str("\nFree settings of the configuration that are not used here:\n");
        }
        for (name, why) in &self.free {
            out.push_str(&format!("  {name}\n    {why}\n"));
        }
        out
    }

    /// What `gamecore check` says about settings profiles use although they do not fit this
    /// machine, and about settings the configuration forces. `used`: per setting, the profiles
    /// that set it. Notes, never errors: one configuration is shared between machines.
    pub fn notes(&self, used: &BTreeMap<&str, Vec<String>>) -> Vec<String> {
        let mut notes = Vec::new();
        // settings only the built-in default asks for: one note for them all, as nobody wrote them
        let mut built_in = Vec::new();
        for (name, setting) in &self.settings {
            // what force_settings does here, whether or not a profile uses the setting
            match (setting.forced, setting.state) {
                (true, State::NoEffect) => notes.push(format!(
                    "note: force_settings: {} is written on this machine although the detection sees no effect: {}",
                    setting.profile_key, setting.reason
                )),
                (true, State::NotApplicable) => notes.push(format!(
                    "note: force_settings: {} cannot be forced on this machine, it is not applicable: {}",
                    setting.profile_key,
                    setting.explain()
                )),
                _ => {}
            }
            let Some(profiles) = used.get(name.as_str()).filter(|p| !p.is_empty()) else {
                continue;
            };
            let what = match setting.state {
                State::Applicable => continue,
                State::NoEffect if setting.forced => continue,
                State::NoEffect => "has no effect on this machine and is not written here",
                State::NotApplicable => "is not applicable on this machine and is skipped here",
            };
            if profiles.len() == 1 && profiles[0] == BUILT_IN {
                built_in.push(setting.profile_key.as_str());
                continue;
            }
            let mut who = profiles
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if profiles.len() > 4 {
                who.push_str(&format!(" and {} more", profiles.len() - 4));
            }
            notes.push(format!(
                "note: {} (set by {who}) {what}: {}",
                setting.profile_key,
                setting.explain()
            ));
        }
        if !built_in.is_empty() {
            let (them, they) = if built_in.len() == 1 {
                ("default", "does")
            } else {
                ("defaults", "do")
            };
            notes.push(format!(
                "note: the built-in {them} {} {they} nothing on this machine and {} not written \
                 here; 'gamecore hardware' says why",
                built_in.join(" and "),
                if built_in.len() == 1 { "is" } else { "are" }
            ));
        }
        notes
    }

    /// What `gamecore check` says about values profiles ask for that the setting `name` does
    /// not offer on this machine. `wanted`: per value, the profiles that ask for it. Notes
    /// like those of [`Hardware::notes`]; a setting that cannot be set at all is covered there.
    pub fn value_notes(&self, name: &str, wanted: &BTreeMap<String, Vec<String>>) -> Vec<String> {
        let Some(setting) = self.settings.get(name).filter(|s| s.written()) else {
            return Vec::new();
        };
        let Some(offered) = &setting.values else {
            return Vec::new();
        };
        let not_installed = setting.not_installed.clone().unwrap_or_default();
        wanted
            .iter()
            .filter(|(value, profiles)| !offered.contains(value) && !profiles.is_empty())
            // forced, a scheduler whose program is not found is handed over all the same
            .filter(|(value, _)| !(setting.forced && not_installed.contains(value)))
            .map(|(value, profiles)| {
                if not_installed.contains(value) {
                    return format!(
                        "note: {} = \"{value}\" (set by {}) is not available here: {value} is \
                         not installed where scx_loader looks for it",
                        setting.profile_key,
                        who(profiles)
                    );
                }
                let mut who = profiles
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                if profiles.len() > 4 {
                    who.push_str(&format!(" and {} more", profiles.len() - 4));
                }
                format!(
                    "note: {} = \"{value}\" (set by {who}) is skipped on this machine, which \
                     offers only {}: {}",
                    setting.profile_key,
                    offered.join(", "),
                    setting.reason
                )
            })
            .collect()
    }
}

impl Hardware {
    /// What `gamecore check` says about `pin_cores` values this machine cannot take: a named
    /// choice it lacks, or CPUs that are not online. `wanted`: per value, the profiles that ask
    /// for it. Notes like those of [`Hardware::notes`].
    pub fn pin_notes(&self, wanted: &BTreeMap<String, Vec<String>>) -> Vec<String> {
        let cores = self.core_sets();
        wanted
            .iter()
            .filter(|(_, profiles)| !profiles.is_empty())
            .filter_map(|(value, profiles)| {
                let reason = cores.resolve(value).err()?;
                Some(format!(
                    "note: pin_cores = \"{value}\" (set by {}) is skipped on this machine: {reason}",
                    who(profiles)
                ))
            })
            .collect()
    }
}

impl Hardware {
    /// Why `mode` is no mode of `scheduler` here: scx_loader has no arguments of its own for
    /// it with that scheduler, which would run as in auto. None: it is one, or nothing is
    /// known about the scheduler's modes (not offered here, scx_loader not answering).
    pub fn scx_mode_unfit(&self, scheduler: &str, mode: ScxMode) -> Option<String> {
        let modes = self
            .settings
            .get(SCHED_EXT)?
            .modes
            .as_ref()?
            .get(scheduler)?;
        (mode != ScxMode::Auto && !modes.iter().any(|own| own == mode.key())).then(|| {
            format!(
                "scx_mode = \"{}\" is not a mode of {scheduler}: scx_loader has only {} for it \
                 on this machine",
                mode.key(),
                modes.join(", ")
            )
        })
    }

    /// What `gamecore check` says about modes profiles ask for that are no mode of the
    /// scheduler they go with: scx_loader has no arguments of its own for them. The daemon
    /// runs the scheduler in auto then; the file stays valid, as it may serve several machines.
    /// `wanted`: per (scheduler, mode), the profiles that ask for it.
    pub fn mode_notes(&self, wanted: &BTreeMap<(String, String), Vec<String>>) -> Vec<String> {
        let Some(setting) = self.settings.get(SCHED_EXT).filter(|s| s.written()) else {
            return Vec::new();
        };
        let (Some(offered), Some(modes)) = (&setting.values, &setting.modes) else {
            return Vec::new();
        };
        wanted
            .iter()
            .filter(|((scheduler, mode), profiles)| {
                !profiles.is_empty()
                    && offered.contains(scheduler)
                    && modes.get(scheduler).is_some_and(|own| !own.contains(mode))
            })
            .map(|((scheduler, mode), profiles)| {
                format!(
                    "note: scx_mode = \"{mode}\" with scx_scheduler = \"{scheduler}\" (set by {}) \
                     is not a mode of {scheduler} in scx_loader on this machine: {scheduler} \
                     runs in auto here",
                    who(profiles)
                )
            })
            .collect()
    }
}

/// Up to four profiles by name, and how many more there are.
fn who(profiles: &[String]) -> String {
    let mut who = profiles
        .iter()
        .take(4)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if profiles.len() > 4 {
        who.push_str(&format!(" and {} more", profiles.len() - 4));
    }
    who
}

/// The sched_ext scheduler: the kernel has to have sched_ext, and scx_loader has to answer
/// on the system bus. `scx`: what scx_loader offers (None: it does not answer), and
/// scx.service, which GameCore never switches against: while it runs GameCore switches
/// nothing, and where it is the only way there is, that is what is said.
fn scx_setting(roots: &Roots, scx: &ScxLook) -> Setting {
    let setting = |state, reason: &str| Setting::new("scx_scheduler", state, reason).values(&[]);
    if !roots.sys.join("kernel/sched_ext").is_dir() {
        return setting(
            State::NotApplicable,
            "the kernel has no sched_ext, so no scheduler of scx_loader can run",
        )
        .hint("use a kernel with sched_ext (Linux 6.12 or later, CONFIG_SCHED_CLASS_EXT)");
    }
    // to switch per game, scx.service gives way to scx_loader; GameCore does not do that
    let make_way = "stop and disable scx.service (scxcli start default does both)";
    let keep = "to keep scx.service, leave scx_scheduler out of the profiles";
    if scx.service == ScxService::Running {
        let hint = if scx.loader {
            format!("use one of the two: to let GameCore switch per game, {make_way}; {keep}")
        } else {
            format!("to let GameCore switch per game, install scx_loader and {make_way}; {keep}")
        };
        return setting(
            State::NotApplicable,
            &crate::knobs::scx_service_reason(scx.loader),
        )
        .hint(hint);
    }
    let Some(offer) = scx.offer.clone() else {
        if scx.service == ScxService::Stopped {
            return setting(
                State::NotApplicable,
                &crate::knobs::scx_service_reason(false),
            )
            .hint(
                "to let GameCore switch per game, install scx_loader; scx.service may stay \
                 installed, but while it runs GameCore switches nothing (scxcli start default \
                 stops and disables it)",
            );
        }
        return setting(
            State::NotApplicable,
            "scx_loader does not answer on the system bus",
        )
        .hint("install scx_loader and the scx schedulers (on NixOS: services.scx-loader.enable)");
    };
    if offer.schedulers.is_empty() && !offer.not_installed.is_empty() {
        let mut found = setting(
            State::NotApplicable,
            "none of the schedulers scx_loader knows is installed where it looks for them",
        )
        .hint(
            "install the scx schedulers in the PATH of scx_loader.service (on NixOS: \
             services.scx-loader.schedsPackages)",
        );
        found.not_installed = Some(offer.not_installed);
        return found;
    }
    let names: Vec<&str> = offer.schedulers.iter().map(String::as_str).collect();
    let mut reason = if scx.loader_ran {
        "scx_loader is running; it starts the sched_ext scheduler a profile names".to_string()
    } else {
        "scx_loader is available (started through D-Bus when needed); it starts the sched_ext \
         scheduler a profile names"
            .to_string()
    };
    if scx.service == ScxService::Stopped {
        reason
            .push_str(" (scx.service is installed too: while it runs, GameCore switches nothing)");
    }
    let mut found = setting(State::Applicable, &reason).values(&names);
    // the modes of what is offered only
    let mut modes = offer.modes;
    modes.retain(|name, _| offer.schedulers.contains(name));
    found.modes = Some(modes);
    found.not_installed = Some(offer.not_installed);
    found
}

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

/// Names of the entries of a directory; empty when it does not exist.
fn entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// `<sys>/devices/system/cpu/cpu<N>` for every N, in numeric order.
fn cpu_dirs(roots: &Roots) -> Vec<PathBuf> {
    let dir = roots.sys.join("devices/system/cpu");
    let mut numbers: Vec<u32> = entries(&dir)
        .iter()
        .filter_map(|name| name.strip_prefix("cpu")?.parse().ok())
        .collect();
    numbers.sort_unstable();
    numbers
        .into_iter()
        .map(|n| dir.join(format!("cpu{n}")))
        .collect()
}

fn read_cpu(roots: &Roots) -> Cpu {
    let cpuinfo = fs::read_to_string(roots.proc.join("cpuinfo")).unwrap_or_default();
    // every logical CPU has its own block; the first one describes the processor
    let field = |name: &str| {
        cpuinfo.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
    };
    let flags = field("flags").unwrap_or_default();
    let has_flag = |flag: &str| flags.split_whitespace().any(|f| f == flag);
    let logical_cpus = cpuinfo
        .lines()
        .filter(|line| {
            line.split_once(':')
                .is_some_and(|(k, _)| k.trim() == "processor")
        })
        .count();

    let vendor = field("vendor_id").unwrap_or_default();
    let model_name = field("model name").unwrap_or_default();
    let l3_caches = read_l3(roots);

    let x3d_by_name = model_name.to_ascii_uppercase().contains("X3D");
    let x3d = if vendor != "AuthenticAMD" || !(x3d_by_name || x3d_switch(roots)) {
        X3d::None
    } else if l3_caches.is_empty() {
        X3d::Unknown
    } else if l3_caches.iter().any(|c| c.size_kb != l3_caches[0].size_kb) {
        X3d::SomeCores
    } else {
        X3d::AllCores
    };

    Cpu {
        vendor,
        model_name,
        family: field("cpu family").and_then(|v| v.parse().ok()),
        model: field("model").and_then(|v| v.parse().ok()),
        logical_cpus,
        kernel: read_trimmed(roots.proc.join("sys/kernel/osrelease")).unwrap_or_default(),
        l3_caches,
        x3d,
        hybrid: read_hybrid(roots),
        split_lock_detect: has_flag("split_lock_detect"),
        bus_lock_detect: has_flag("bus_lock_detect"),
        online: read_trimmed(roots.sys.join("devices/system/cpu/online")).unwrap_or_default(),
    }
}

/// Every L3 cache once, found through the cache directories of the CPUs sharing it.
fn read_l3(roots: &Roots) -> Vec<L3Cache> {
    let mut caches: Vec<L3Cache> = Vec::new();
    for cpu in cpu_dirs(roots) {
        let cache = cpu.join("cache");
        for index in entries(&cache) {
            let dir = cache.join(&index);
            if !index.starts_with("index")
                || read_trimmed(dir.join("level")).as_deref() != Some("3")
            {
                continue;
            }
            let (Some(cpus), Some(size_kb)) = (
                read_trimmed(dir.join("shared_cpu_list")),
                read_trimmed(dir.join("size")).and_then(|size| parse_size_kb(&size)),
            ) else {
                continue;
            };
            if !caches.iter().any(|known| known.cpus == cpus) {
                caches.push(L3Cache { cpus, size_kb });
            }
        }
    }
    caches
}

/// "98304K" as the kernel writes cache sizes; "96M" is understood too.
fn parse_size_kb(text: &str) -> Option<u64> {
    let digits = text.trim_end_matches(|c: char| !c.is_ascii_digit());
    let number: u64 = digits.parse().ok()?;
    match &text[digits.len()..] {
        "K" | "" => Some(number),
        "M" => Some(number * 1024),
        _ => None,
    }
}

fn read_hybrid(roots: &Roots) -> Option<Hybrid> {
    let cpus = |pmu: &str| {
        read_trimmed(
            roots
                .sys
                .join("bus/event_source/devices")
                .join(pmu)
                .join("cpus"),
        )
        .filter(|list| !list.is_empty())
    };
    Some(Hybrid {
        performance_cpus: cpus("cpu_core")?,
        efficiency_cpus: cpus("cpu_atom")?,
        low_power_cpus: cpus("cpu_lowpower"),
    })
}

/// Is the switch `amd_x3d_mode` there?
fn x3d_switch(roots: &Roots) -> bool {
    let driver = roots.sys.join("bus/platform/drivers/amd_x3d_vcache");
    entries(&driver)
        .iter()
        .any(|device| driver.join(device).join("amd_x3d_mode").exists())
}

/// "6.12.10-arch1" -> (6, 12)
fn kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut parts = release.split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn x3d_setting(roots: &Roots, cpu: &Cpu) -> Setting {
    let setting = |state, reason: &str| Setting::new("x3d_mode", state, reason);
    if x3d_switch(roots) {
        return setting(
            State::Applicable,
            "the kernel driver amd_x3d_vcache offers the switch between cache and frequency mode",
        );
    }
    match cpu.x3d {
        X3d::None => setting(State::NotApplicable, "this is not an AMD X3D processor"),
        X3d::AllCores => setting(
            State::NotApplicable,
            "every core of this X3D processor has the large cache, so there is nothing to choose between",
        ),
        X3d::Unknown => setting(
            State::NotApplicable,
            "an X3D processor by name, but its cache layout cannot be read and the kernel offers no switch",
        ),
        X3d::SomeCores => {
            let (major, minor) = X3D_DRIVER_SINCE;
            let firmware_offers_it = entries(&roots.sys.join("bus/acpi/devices"))
                .iter()
                .any(|device| device.starts_with(&format!("{X3D_ACPI_ID}:")));
            if kernel_version(&cpu.kernel).is_some_and(|version| version < X3D_DRIVER_SINCE) {
                Setting::new(
                    "x3d_mode",
                    State::NotApplicable,
                    format!(
                        "kernel {} is older than {major}.{minor}, which brought the driver amd_x3d_vcache",
                        cpu.kernel
                    ),
                )
                .hint(format!("use kernel {major}.{minor} or newer"))
            } else if firmware_offers_it {
                setting(
                    State::NotApplicable,
                    "the firmware offers the switch (ACPI device AMDI0101), but the kernel driver amd_x3d_vcache is not active",
                )
                .hint("load the module amd_3d_vcache (modprobe amd_3d_vcache); a kernel built without CONFIG_AMD_3D_VCACHE does not have it")
            } else {
                setting(
                    State::NotApplicable,
                    "the firmware does not offer the switch (no ACPI device AMDI0101)",
                )
                .hint("update the BIOS and check its 3D V-Cache settings")
            }
        }
    }
}

fn split_lock_setting(roots: &Roots, cpu: &Cpu) -> Setting {
    let setting = |state, reason: &str| Setting::new("disable_split_lock", state, reason);
    if !roots.proc.join("sys/kernel/split_lock_mitigate").exists() {
        return setting(
            State::NotApplicable,
            "this kernel has no switch kernel.split_lock_mitigate (x86 only, since kernel 6.2)",
        );
    }
    // The kernel slows a program down only when a split lock raises #AC (arch/x86/kernel/cpu/
    // bus_lock.c: split_lock_warn is the only reader of the switch). A bus lock caught by #DB is
    // warned about and nothing else.
    if !cpu.split_lock_detect {
        return setting(
            State::NoEffect,
            if cpu.bus_lock_detect {
                "this processor reports bus-lock detection only, for which the kernel warns but never slows a program down"
            } else {
                "this processor reports no split-lock detection, so the kernel never slows a program down for it"
            },
        );
    }
    let cmdline = fs::read_to_string(roots.proc.join("cmdline")).unwrap_or_default();
    // as in the kernel, the first split_lock_detect= on the command line counts
    let mode = cmdline
        .split_whitespace()
        .find_map(|arg| arg.strip_prefix("split_lock_detect="));
    match mode {
        Some("off") => setting(
            State::NoEffect,
            "split-lock detection is off (boot parameter split_lock_detect=off)",
        ),
        Some("fatal") => setting(
            State::NoEffect,
            "a program taking a split lock is killed, not slowed down (boot parameter split_lock_detect=fatal)",
        ),
        Some(mode) if mode.starts_with("ratelimit:") => setting(
            State::NoEffect,
            "bus locks are rate-limited instead, which this switch does not change (boot parameter split_lock_detect=ratelimit)",
        ),
        _ => setting(
            State::Applicable,
            "the kernel slows down a program that takes split locks; the switch turns that off",
        ),
    }
}

/// The CPU priority (`nice`) of a game's threads. It always orders them against what shares
/// their group; how far that reaches depends on how the kernel groups processes
/// (docs/hardware.md, "nice"):
///
/// * the cgroup `cpu` controller is on (systemd turns it on for the user sessions): processes
///   share the CPU by cgroup first, by nice only within one;
/// * else, with `kernel.sched_autogroup_enabled = 1`, by session (autogroup) first - a group
///   GameCore does not set, so nice does little and counts as no effect;
/// * else nice orders the game against every other program.
fn nice_setting(roots: &Roots) -> Setting {
    let setting = |state, reason: &str| Setting::new("nice", state, reason);
    // kernel/sched/autogroup.c, task_wants_autogroup: only a task of the root task group
    // goes into an autogroup, and with the cpu controller on, every user process is in another
    let cpu_controller = read_trimmed(roots.sys.join("fs/cgroup/cgroup.subtree_control"))
        .is_some_and(|controllers| controllers.split_whitespace().any(|c| c == "cpu"));
    let autogroup =
        read_trimmed(roots.proc.join("sys/kernel/sched_autogroup_enabled")).as_deref() == Some("1");
    if cpu_controller {
        setting(
            State::Applicable,
            "nice orders the game's threads against the other processes of its cgroup (for a \
             Steam game: Steam and what Steam starts, such as shader compilation); against \
             programs in other cgroups the cgroups' CPU weight decides, which cpu_weight sets",
        )
    } else if autogroup {
        setting(
            State::NoEffect,
            "the kernel shares the CPU by session first (kernel.sched_autogroup_enabled = 1), \
             so nice orders the game only against processes of its own session",
        )
        .hint(
            "turn autogroups off (sysctl kernel.sched_autogroup_enabled = 0, or noautogroup on \
             the kernel command line); GameCore does not set the session's own priority \
             (/proc/PID/autogroup), and force_settings = [\"nice\"] writes nice anyway",
        )
    } else {
        setting(
            State::Applicable,
            "nice orders the game's threads against every other program",
        )
    }
}

/// The CPU weight of the game's systemd unit (`cpu_weight`): systemd has to run the machine
/// (`/proc/1/comm`), and the cgroup `cpu` controller has to be there (cgroup v2,
/// `/sys/fs/cgroup/cgroup.controllers`); systemd turns it on where a unit has a weight.
fn weight_setting(roots: &Roots) -> Setting {
    let setting = |state, reason: &str| Setting::new("cpu_weight", state, reason);
    if read_trimmed(roots.proc.join("1/comm")).as_deref() != Some("systemd") {
        return setting(
            State::NotApplicable,
            "the machine does not run systemd, which owns the CPU weight of a unit",
        );
    }
    let controllers = read_trimmed(roots.sys.join("fs/cgroup/cgroup.controllers"));
    if !controllers.is_some_and(|list| list.split_whitespace().any(|c| c == "cpu")) {
        return setting(
            State::NotApplicable,
            "the kernel offers no cgroup cpu controller in the unified hierarchy (cgroup v2)",
        )
        .hint("boot with the unified cgroup hierarchy (systemd's default since version 247)");
    }
    setting(
        State::Applicable,
        "systemd sets the CPU weight of the unit the game runs in (CPUWeight=); that unit is \
         often more than the game - for a Steam game Steam's scope, with Steam and all its \
         games - and all of it gets the weight",
    )
}

/// Block devices that are no disks of their own: they have no I/O scheduler that matters.
const NO_DISK: [&str; 7] = ["loop", "ram", "zram", "dm-", "md", "nbd", "sr"];

/// The I/O priority (`io_priority`) of a game's threads: only an I/O scheduler that honours
/// it does anything with it - bfq (class and level) and mq-deadline (the class only), not
/// none or kyber (block/bfq-iosched.c, block/mq-deadline.c `ioprio_class_to_prio`).
fn io_setting(roots: &Roots) -> Setting {
    let setting = |state, reason: String| Setting::new("io_priority", state, reason);
    let block = roots.sys.join("block");
    let mut by_scheduler: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for disk in entries(&block) {
        if NO_DISK.iter().any(|prefix| disk.starts_with(prefix)) {
            continue;
        }
        let Some(line) = read_trimmed(block.join(&disk).join("queue/scheduler")) else {
            continue;
        };
        // "[none] mq-deadline kyber": the one in brackets is in use
        let chosen = line
            .split_whitespace()
            .find_map(|word| word.strip_prefix('[')?.strip_suffix(']'))
            .unwrap_or(line.as_str());
        by_scheduler
            .entry(chosen.to_string())
            .or_default()
            .push(disk);
    }
    for disks in by_scheduler.values_mut() {
        disks.sort();
    }
    let on = |scheduler: &str| by_scheduler.get(scheduler).map(|disks| disks.join(", "));
    let others = |except: &[&str]| -> String {
        let rest: Vec<String> = by_scheduler
            .iter()
            .filter(|(scheduler, _)| !except.contains(&scheduler.as_str()))
            .map(|(scheduler, disks)| format!("{} ({scheduler})", disks.join(", ")))
            .collect();
        if rest.is_empty() {
            String::new()
        } else {
            format!("; not on {}, whose scheduler ignores it", rest.join(", "))
        }
    };
    let hint = "switch the disk the games are on to the bfq scheduler (kernel option \
                CONFIG_IOSCHED_BFQ), for example with a udev rule: ACTION==\"add|change\", \
                KERNEL==\"nvme[0-9]*n[0-9]*\", ATTR{queue/scheduler}=\"bfq\"; GameCore looks \
                again when it is reloaded";
    if let Some(disks) = on("bfq") {
        let mut found = setting(
            State::Applicable,
            format!(
                "the I/O scheduler bfq on {disks} honours class and level{}",
                others(&["bfq", "mq-deadline"])
            ),
        );
        if let Some(deadline) = on("mq-deadline") {
            found.reason.push_str(&format!(
                "; mq-deadline on {deadline} honours the class but not the level"
            ));
        }
        return found;
    }
    if let Some(disks) = on("mq-deadline") {
        return setting(
            State::Applicable,
            format!(
                "the I/O scheduler mq-deadline on {disks} honours the class (realtime, \
                 best-effort, idle) but not the level{}",
                others(&["mq-deadline"])
            ),
        )
        .hint(hint);
    }
    let reason = if by_scheduler.is_empty() {
        "no disk with an I/O scheduler was found".to_string()
    } else {
        let disks: Vec<String> = by_scheduler
            .iter()
            .map(|(scheduler, disks)| format!("{} ({scheduler})", disks.join(", ")))
            .collect();
        format!(
            "no disk has an I/O scheduler that honours I/O priorities: {}",
            disks.join(", ")
        )
    };
    setting(State::NoEffect, reason).hint(hint)
}

/// Pinning a game to cores (`pin_cores`) works wherever there is more than one core; which
/// named choices there are depends on the processor.
fn pin_setting(cores: &CoreSets) -> Setting {
    let mut named = Vec::new();
    let mut sets = BTreeMap::new();
    if let Ok(cpus) = &cores.cache {
        named.push("cache");
        sets.insert("cache".to_string(), cpus.to_string());
    }
    if let Ok(cpus) = &cores.performance {
        named.push("p-cores");
        sets.insert("p-cores".to_string(), cpus.to_string());
    }
    let mut setting = Setting::new(
        "pin_cores",
        State::Applicable,
        "the game's threads can be restricted to a set of cores; unlike the cache mode of \
         x3d_mode, which only ranks the cores, a game pinned to too few cores loses what does \
         not fit",
    )
    .values(&named);
    setting.sets = Some(sets);
    setting
}

fn power_setting(roots: &Roots, power_profiles: Option<Vec<String>>) -> Setting {
    let setting = |state, reason: &str| Setting::new("power_profile", state, reason).values(&[]);
    if let Some(offered) = power_profiles {
        // strongest first, and only what a profile can name
        let known: Vec<&str> = PowerProfile::NAMES
            .into_iter()
            .filter(|name| offered.iter().any(|profile| profile == name))
            .collect();
        return setting(
            State::Applicable,
            "power-profiles-daemon is running; its profile is switched",
        )
        .values(&known);
    }
    let governor = cpu_dirs(roots)
        .into_iter()
        .map(|cpu| cpu.join("cpufreq"))
        .find(|dir| dir.join("scaling_governor").exists());
    let Some(cpufreq) = governor else {
        return setting(
            State::NotApplicable,
            "neither power-profiles-daemon nor a CPU frequency driver is there",
        )
        .hint("start power-profiles-daemon");
    };
    let offered = read_trimmed(cpufreq.join("scaling_available_governors"));
    if offered.is_some_and(|list| !list.split_whitespace().any(|g| g == "performance")) {
        return setting(
            State::NotApplicable,
            "no power-profiles-daemon, and the CPU frequency driver offers no performance governor",
        )
        .hint("start power-profiles-daemon");
    }
    setting(State::Applicable, GOVERNOR_ONLY).values(&["performance"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// One of the trees in tests/fixtures/hardware.
    fn fixture(name: &str) -> Hardware {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hardware")
            .join(name);
        assert!(root.join("proc/cpuinfo").exists(), "fixture {name} missing");
        detect(&Roots::under(&root), None)
    }

    /// A small hand-made tree: files as (path below the root, content).
    fn tree(tag: &str, files: &[(&str, &str)]) -> TempDir {
        let dir = TempDir::new(tag);
        for (path, content) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        dir
    }

    const AMD: &str = "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7950X3D 16-Core Processor\nflags\t\t: fpu ht\n";
    const CCD0: (&str, &str, &str) = (
        "sys/devices/system/cpu/cpu0/cache/index3/level",
        "sys/devices/system/cpu/cpu0/cache/index3/size",
        "sys/devices/system/cpu/cpu0/cache/index3/shared_cpu_list",
    );
    const CCD1: (&str, &str, &str) = (
        "sys/devices/system/cpu/cpu8/cache/index3/level",
        "sys/devices/system/cpu/cpu8/cache/index3/size",
        "sys/devices/system/cpu/cpu8/cache/index3/shared_cpu_list",
    );

    /// A 7950X3D-like tree (two L3 caches of different size) with the given extra files.
    fn two_ccds(tag: &str, kernel: &str, extra: &[(&str, &str)]) -> Hardware {
        let mut files = vec![
            ("proc/cpuinfo", AMD),
            ("proc/sys/kernel/osrelease", kernel),
            (CCD0.0, "3\n"),
            (CCD0.1, "98304K\n"),
            (CCD0.2, "0-7,16-23\n"),
            (CCD1.0, "3\n"),
            (CCD1.1, "32768K\n"),
            (CCD1.2, "8-15,24-31\n"),
        ];
        files.extend_from_slice(extra);
        let dir = tree(tag, &files);
        detect(&Roots::under(dir.path()), None)
    }

    fn state(hardware: &Hardware, name: &str) -> State {
        hardware.settings[name].state
    }

    #[test]
    fn the_9950x3d_of_the_development_machine() {
        let hw = fixture("9950x3d");
        assert_eq!(hw.cpu.vendor, "AuthenticAMD");
        assert_eq!(hw.cpu.model_name, "AMD Ryzen 9 9950X3D 16-Core Processor");
        assert_eq!((hw.cpu.family, hw.cpu.model), (Some(26), Some(68)));
        assert_eq!(hw.cpu.logical_cpus, 32);
        assert_eq!(
            hw.cpu.l3_caches,
            [
                L3Cache {
                    cpus: "0-7,16-23".to_string(),
                    size_kb: 98304
                },
                L3Cache {
                    cpus: "8-15,24-31".to_string(),
                    size_kb: 32768
                },
            ]
        );
        assert_eq!(hw.cpu.x3d, X3d::SomeCores);
        assert_eq!(hw.cpu.hybrid, None);
        assert_eq!(state(&hw, X3D_MODE), State::Applicable);
        // bus-lock detection only: the mitigation switch exists but is never consulted
        assert!(hw.cpu.bus_lock_detect && !hw.cpu.split_lock_detect);
        assert_eq!(state(&hw, SPLIT_LOCK), State::NoEffect);
        assert!(
            hw.settings[SPLIT_LOCK].reason.contains("bus-lock"),
            "{}",
            hw.settings[SPLIT_LOCK].reason
        );
        // no power-profiles-daemon in the test, so the governor it is
        assert_eq!(state(&hw, POWER_PROFILE), State::Applicable);
        assert!(hw.settings[POWER_PROFILE].reason.contains("governor"));
    }

    #[test]
    fn an_x3d_with_one_ccd_has_nothing_to_switch() {
        let hw = fixture("9800x3d-one-ccd");
        assert_eq!(hw.cpu.x3d, X3d::AllCores);
        assert_eq!(hw.cpu.l3_caches.len(), 1);
        let setting = &hw.settings[X3D_MODE];
        assert_eq!(setting.state, State::NotApplicable);
        assert!(setting.reason.contains("every core"), "{}", setting.reason);
        assert_eq!(setting.hint, None);
    }

    #[test]
    fn the_captured_5800x3d_offers_the_power_profile_only() {
        let hw = fixture("5800x3d");
        assert_eq!(hw.cpu.model_name, "AMD Ryzen 7 5800X3D 8-Core Processor");
        assert_eq!((hw.cpu.family, hw.cpu.model), (Some(25), Some(33)));
        assert_eq!((hw.cpu.logical_cpus, hw.cpu.kernel.as_str()), (16, "7.3.6"));
        assert_eq!(
            hw.cpu.l3_caches,
            [L3Cache {
                cpus: "0-15".to_string(),
                size_kb: 98304
            }]
        );
        assert_eq!((hw.cpu.x3d, &hw.cpu.hybrid), (X3d::AllCores, &None));
        assert_eq!(state(&hw, X3D_MODE), State::NotApplicable);
        assert!(hw.settings[X3D_MODE].reason.contains("every core"));
        // Zen 3 has neither split-lock nor bus-lock detection
        assert!(!hw.cpu.split_lock_detect && !hw.cpu.bus_lock_detect);
        assert_eq!(state(&hw, SPLIT_LOCK), State::NoEffect);
        // amd-pstate-epp offers performance and powersave, so the governor can be switched
        assert_eq!(state(&hw, POWER_PROFILE), State::Applicable);
        assert_eq!(
            hw.settings[POWER_PROFILE].values.as_deref(),
            Some(&["performance".to_string()][..])
        );
        // the kernel has sched_ext; scx_loader is not asked in a test
        let scx = &hw.settings[SCHED_EXT];
        assert_eq!(scx.state, State::NotApplicable);
        assert!(scx.reason.contains("scx_loader"), "{}", scx.reason);

        // as on that machine, with power-profiles-daemon running
        let names = PowerProfile::NAMES.map(String::from).to_vec();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware/5800x3d");
        let with_daemon = detect(&Roots::under(&root), Some(names.clone()));
        assert!(with_daemon.settings[POWER_PROFILE]
            .reason
            .contains("power-profiles-daemon"));
        assert_eq!(with_daemon.settings[POWER_PROFILE].values, Some(names));

        // read as a captured tree, neither service is said to be missing: nobody asked them
        let tree = detect_tree(&Roots::under(&root));
        assert_eq!(state(&tree, POWER_PROFILE), State::Applicable);
        assert!(tree.settings[POWER_PROFILE]
            .reason
            .starts_with("power-profiles-daemon is not asked for a captured tree; "));
        assert_eq!(
            tree.settings[SCHED_EXT].reason,
            "scx_loader is not asked for a captured tree"
        );
        // nor the sessions of the machine this runs on, for the idle inhibitor
        assert_eq!(
            tree.settings[IDLE_INHIBITOR].reason,
            "the idle services of the sessions and systemd-logind are not asked for a captured tree"
        );
        // and a tree without a frequency driver says that much
        let dir = TempDir::new("tree-no-cpufreq");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::write(
            dir.path().join("proc/cpuinfo"),
            "vendor_id\t: AuthenticAMD\n",
        )
        .unwrap();
        let bare = detect_tree(&Roots::under(dir.path()));
        assert_eq!(
            bare.settings[POWER_PROFILE].reason,
            "power-profiles-daemon is not asked for a captured tree, and there is no CPU \
             frequency driver"
        );
    }

    #[test]
    fn a_two_ccd_x3d_on_an_old_kernel_names_the_kernel() {
        let hw = fixture("7950x3d-no-driver");
        assert_eq!(hw.cpu.x3d, X3d::SomeCores);
        let setting = &hw.settings[X3D_MODE];
        assert_eq!(setting.state, State::NotApplicable);
        assert!(
            setting.reason.contains("6.12.10") && setting.reason.contains("6.13"),
            "{}",
            setting.reason
        );
        assert_eq!(setting.hint.as_deref(), Some("use kernel 6.13 or newer"));
    }

    #[test]
    fn a_two_ccd_x3d_whose_driver_is_not_loaded_says_how_to_load_it() {
        let hw = two_ccds(
            "nodriver",
            "6.17.4\n",
            &[("sys/bus/acpi/devices/AMDI0101:00/hid", "AMDI0101\n")],
        );
        let setting = &hw.settings[X3D_MODE];
        assert_eq!(setting.state, State::NotApplicable);
        assert!(setting.reason.contains("not active"), "{}", setting.reason);
        assert!(setting
            .hint
            .as_deref()
            .unwrap()
            .contains("modprobe amd_3d_vcache"));
    }

    #[test]
    fn a_two_ccd_x3d_whose_firmware_hides_the_switch_points_to_the_bios() {
        let hw = two_ccds("nofirmware", "6.17.4\n", &[]);
        let setting = &hw.settings[X3D_MODE];
        assert_eq!(setting.state, State::NotApplicable);
        assert!(setting.reason.contains("firmware does not offer"));
        assert!(setting.hint.as_deref().unwrap().contains("BIOS"));
    }

    #[test]
    fn the_switch_alone_makes_the_mode_applicable() {
        let hw = two_ccds(
            "switch",
            "6.17.4\n",
            &[(
                "sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00/amd_x3d_mode",
                "frequency\n",
            )],
        );
        assert_eq!(state(&hw, X3D_MODE), State::Applicable);
    }

    #[test]
    fn an_amd_processor_with_unequal_caches_is_no_x3d_without_the_name() {
        // Zen 5 next to Zen 5c cores: two L3 sizes, no 3D V-Cache
        let dir = tree(
            "zen5c",
            &[
                (
                    "proc/cpuinfo",
                    "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen AI 9 HX 370 w/ Radeon 890M\n",
                ),
                (CCD0.0, "3\n"),
                (CCD0.1, "16384K\n"),
                (CCD0.2, "0-7\n"),
                (CCD1.0, "3\n"),
                (CCD1.1, "8192K\n"),
                (CCD1.2, "8-23\n"),
            ],
        );
        let hw = detect(&Roots::under(dir.path()), None);
        assert_eq!(hw.cpu.x3d, X3d::None);
        assert_eq!(hw.cpu.l3_caches.len(), 2);
        assert_eq!(state(&hw, X3D_MODE), State::NotApplicable);
    }

    #[test]
    fn an_intel_hybrid_processor_lists_its_core_types() {
        let hw = fixture("intel-hybrid");
        assert_eq!(hw.cpu.vendor, "GenuineIntel");
        assert_eq!(
            hw.cpu.hybrid,
            Some(Hybrid {
                performance_cpus: "0-15".to_string(),
                efficiency_cpus: "16-19".to_string(),
                low_power_cpus: None,
            })
        );
        assert_eq!(hw.cpu.x3d, X3d::None);
        assert_eq!(state(&hw, X3D_MODE), State::NotApplicable);
        // #AC split-lock detection: here the mitigation switch does something
        assert_eq!(state(&hw, SPLIT_LOCK), State::Applicable);
    }

    #[test]
    fn a_third_core_type_is_listed_too() {
        let dir = tree(
            "lowpower",
            &[
                ("sys/bus/event_source/devices/cpu_core/cpus", "0-5\n"),
                ("sys/bus/event_source/devices/cpu_atom/cpus", "6-13\n"),
                ("sys/bus/event_source/devices/cpu_lowpower/cpus", "14-15\n"),
            ],
        );
        let hybrid = read_hybrid(&Roots::under(dir.path())).unwrap();
        assert_eq!(hybrid.low_power_cpus.as_deref(), Some("14-15"));
        // one core type alone is no hybrid processor
        let dir = tree(
            "pcores",
            &[("sys/bus/event_source/devices/cpu_core/cpus", "0-15\n")],
        );
        assert_eq!(read_hybrid(&Roots::under(dir.path())), None);
    }

    #[test]
    fn a_plain_processor_offers_only_the_power_profile() {
        let hw = fixture("plain");
        assert_eq!((hw.cpu.x3d, &hw.cpu.hybrid), (X3d::None, &None));
        assert_eq!(state(&hw, X3D_MODE), State::NotApplicable);
        assert_eq!(state(&hw, SPLIT_LOCK), State::NoEffect);
        assert!(hw.settings[SPLIT_LOCK]
            .reason
            .contains("no split-lock detection"));
        assert_eq!(state(&hw, POWER_PROFILE), State::Applicable);
    }

    #[test]
    fn a_laptop_says_whether_it_runs_on_mains_or_battery() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware/i5-8350u-laptop");
        let laptop = detect_tree(&Roots::under(&root));
        let power = laptop.power.as_ref().unwrap();
        assert!(!power.on_battery);
        assert_eq!(power.describe(), "on AC (BAT0 81 %, BAT1 96 %)");
        assert!(laptop
            .describe()
            .contains("\nPower:    on AC (BAT0 81 %, BAT1 96 %)\n"));
        let json: serde_json::Value = serde_json::from_str(&laptop.to_json()).unwrap();
        assert_eq!(json["power"]["on_battery"], false);
        assert_eq!(json["power"]["batteries"][0]["status"], "Not charging");

        // the adapter pulled
        let dir = TempDir::new("on-battery");
        let class = dir.path().join("sys/class/power_supply");
        for (supply, files) in [
            ("AC", &[("type", "Mains"), ("online", "0")][..]),
            (
                "BAT0",
                &[
                    ("type", "Battery"),
                    ("status", "Discharging"),
                    ("capacity", "47"),
                ],
            ),
            // a mouse's battery is not the machine's
            (
                "hidpp_battery_0",
                &[("type", "Battery"), ("scope", "Device"), ("capacity", "5")],
            ),
        ] {
            fs::create_dir_all(class.join(supply)).unwrap();
            for (file, value) in files {
                fs::write(class.join(supply).join(file), format!("{value}\n")).unwrap();
            }
        }
        let power = power_supply(&dir.path().join("sys")).unwrap();
        assert!(power.on_battery);
        assert_eq!(power.describe(), "on battery (BAT0 47 %)");
        // without an adapter listed, a discharging battery tells
        fs::remove_dir_all(class.join("AC")).unwrap();
        assert!(power_supply(&dir.path().join("sys")).unwrap().on_battery);

        // a desktop has no battery: no line, no key
        let desktop = fixture("5800x3d");
        assert_eq!(desktop.power, None);
        assert!(!desktop.describe().contains("Power:"));
        assert!(!desktop.to_json().contains("\"power\""));
    }

    #[test]
    fn an_older_intel_laptop_has_the_split_lock_switch_but_no_detection() {
        // captured from a ThinkPad T480: Core i5-8350U (Kaby Lake R), 4 cores with HT,
        // intel_pstate, a kernel with sched_ext but no scheduler loaded
        let hw = fixture("i5-8350u-laptop");
        assert_eq!(hw.cpu.vendor, "GenuineIntel");
        assert_eq!(
            hw.cpu.model_name,
            "Intel(R) Core(TM) i5-8350U CPU @ 1.70GHz"
        );
        assert_eq!((hw.cpu.family, hw.cpu.model), (Some(6), Some(142)));
        assert_eq!(hw.cpu.logical_cpus, 8);
        assert_eq!(hw.cpu.kernel, "6.18.64");
        assert_eq!(
            hw.cpu.l3_caches,
            [L3Cache {
                cpus: "0-7".to_string(),
                size_kb: 6144
            }]
        );
        assert_eq!((hw.cpu.x3d, &hw.cpu.hybrid), (X3d::None, &None));
        assert_eq!(state(&hw, X3D_MODE), State::NotApplicable);
        // kernel.split_lock_mitigate exists, but the processor has neither split-lock nor
        // bus-lock detection, so the switch has nothing to act on
        assert!(!hw.cpu.split_lock_detect && !hw.cpu.bus_lock_detect);
        assert_eq!(state(&hw, SPLIT_LOCK), State::NoEffect);
        assert!(
            hw.settings[SPLIT_LOCK]
                .reason
                .contains("no split-lock detection"),
            "{}",
            hw.settings[SPLIT_LOCK].reason
        );
        // no power-profiles-daemon in the test: intel_pstate's performance governor stands in
        let power = &hw.settings[POWER_PROFILE];
        assert_eq!(power.state, State::Applicable);
        assert_eq!(
            power.values.as_deref(),
            Some(&["performance".to_string()][..])
        );
        // the kernel has sched_ext; what is missing is scx_loader
        let scx = &hw.settings["sched_ext"];
        assert_eq!(scx.state, State::NotApplicable);
        assert!(
            scx.reason.contains("scx_loader does not answer"),
            "{}",
            scx.reason
        );
        // captured before capture.sh copied the disks' I/O schedulers: no disk is known
        assert_eq!(
            hw.without_effect().into_iter().collect::<Vec<_>>(),
            [IO_PRIORITY, SPLIT_LOCK]
        );
    }

    #[test]
    fn split_lock_depends_on_the_kernel_switch_and_the_boot_parameter() {
        let intel = "processor\t: 0\nvendor_id\t: GenuineIntel\nflags\t\t: fpu split_lock_detect bus_lock_detect\n";
        let with = |tag: &str, files: &[(&str, &str)]| {
            let dir = tree(tag, files);
            detect(&Roots::under(dir.path()), None).settings[SPLIT_LOCK].clone()
        };
        // a kernel without the switch
        let none = with("sl-none", &[("proc/cpuinfo", intel)]);
        assert_eq!(none.state, State::NotApplicable);

        let switch = ("proc/sys/kernel/split_lock_mitigate", "1\n");
        let plain = with("sl-warn", &[("proc/cpuinfo", intel), switch]);
        assert_eq!(plain.state, State::Applicable);

        for (mode, word) in [
            ("off", "off"),
            ("fatal", "killed"),
            ("ratelimit:100", "rate-limited"),
        ] {
            let cmdline = format!("quiet split_lock_detect={mode} splash\n");
            let setting = with(
                "sl-mode",
                &[
                    ("proc/cpuinfo", intel),
                    switch,
                    ("proc/cmdline", cmdline.as_str()),
                ],
            );
            assert_eq!(setting.state, State::NoEffect, "{mode}");
            assert!(setting.reason.contains(word), "{}", setting.reason);
        }
        let warn = with(
            "sl-explicit",
            &[
                ("proc/cpuinfo", intel),
                switch,
                ("proc/cmdline", "split_lock_detect=warn\n"),
            ],
        );
        assert_eq!(warn.state, State::Applicable);
    }

    #[test]
    fn the_power_profile_needs_the_daemon_or_a_performance_governor() {
        let governor = "sys/devices/system/cpu/cpu0/cpufreq/scaling_governor";
        let offered = "sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors";
        let power = |tag: &str, files: &[(&str, &str)], daemon: Option<&[&str]>| {
            let dir = tree(tag, files);
            let profiles = daemon.map(|list| list.iter().map(|p| p.to_string()).collect());
            detect(&Roots::under(dir.path()), profiles).settings[POWER_PROFILE].clone()
        };
        let values = |setting: &Setting| setting.values.clone().expect("a list of values");
        // power-profiles-daemon answers in its own order; the list is strongest first
        let daemon = power(
            "pp-daemon",
            &[],
            Some(&["power-saver", "balanced", "performance"]),
        );
        assert_eq!(daemon.state, State::Applicable);
        assert!(daemon.reason.contains("power-profiles-daemon is running"));
        assert_eq!(values(&daemon), ["performance", "balanced", "power-saver"]);
        // a machine without a performance profile, and a profile this program does not know
        let two = power(
            "pp-two",
            &[(governor, "powersave\n")],
            Some(&["power-saver", "balanced", "turbo"]),
        );
        assert_eq!(two.state, State::Applicable);
        assert_eq!(values(&two), ["balanced", "power-saver"]);

        let none = power("pp-none", &[], None);
        assert_eq!(none.state, State::NotApplicable);
        assert!(values(&none).is_empty());
        // without the daemon the governor stands in, for "performance" only
        let governed = power("pp-gov", &[(governor, "powersave\n")], None);
        assert_eq!(governed.state, State::Applicable);
        assert_eq!(values(&governed), ["performance"]);
        assert!(governed.reason.contains("can only do \"performance\""));
        let fixed = power(
            "pp-fixed",
            &[
                (governor, "ondemand\n"),
                (offered, "ondemand conservative\n"),
            ],
            None,
        );
        assert_eq!(fixed.state, State::NotApplicable);
        assert!(fixed.reason.contains("no performance governor"));
        assert!(values(&fixed).is_empty());

        // in the JSON only this setting has the list, and the text names it
        let dir = tree("pp-shown", &[(governor, "powersave\n")]);
        let hw = detect(
            &Roots::under(dir.path()),
            Some(vec!["balanced".to_string(), "power-saver".to_string()]),
        );
        let value: serde_json::Value = serde_json::from_str(&hw.to_json()).unwrap();
        assert_eq!(
            value["settings"]["power_profile"]["values"],
            serde_json::json!(["balanced", "power-saver"])
        );
        assert!(value["settings"]["x3d_mode"].get("values").is_none());
        assert!(value["settings"]["split_lock_mitigate"]
            .get("values")
            .is_none());
        assert!(
            hw.describe().contains("-> offers: balanced, power-saver\n"),
            "{}",
            hw.describe()
        );
    }

    #[test]
    fn a_power_profile_that_is_not_offered_here_is_a_note_for_check() {
        let governor = "sys/devices/system/cpu/cpu0/cpufreq/scaling_governor";
        let dir = tree("pp-notes", &[(governor, "powersave\n")]);
        let who = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
        wanted.insert("performance".to_string(), who(&["the built-in default"]));
        wanted.insert(
            "power-saver".to_string(),
            who(&["game \"a\"", "game \"b\""]),
        );
        wanted.insert("balanced".to_string(), who(&["[default]"]));

        // all three on offer: nothing to say
        let all = detect(
            &Roots::under(dir.path()),
            Some(PowerProfile::NAMES.map(String::from).to_vec()),
        );
        assert!(all.value_notes(POWER_PROFILE, &wanted).is_empty());

        // no performance profile: one note for the value, with who asks for it
        let two = detect(
            &Roots::under(dir.path()),
            Some(vec!["power-saver".to_string(), "balanced".to_string()]),
        );
        assert_eq!(
            two.value_notes(POWER_PROFILE, &wanted),
            ["note: power_profile = \"performance\" (set by the built-in default) is skipped on this \
              machine, which offers only balanced, power-saver: power-profiles-daemon is running; \
              its profile is switched"]
        );

        // the governor: everything but performance
        let governed = detect(&Roots::under(dir.path()), None);
        let notes = governed.value_notes(POWER_PROFILE, &wanted);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].starts_with(
                "note: power_profile = \"balanced\" (set by [default]) is skipped on this machine, \
                 which offers only performance: "
            ),
            "{}",
            notes[0]
        );
        assert!(
            notes[1].contains("power_profile = \"power-saver\" (set by game \"a\", game \"b\")"),
            "{}",
            notes[1]
        );

        // a setting that is not there at all is the business of `notes`, not of this
        let bare = tree("pp-notes-none", &[]);
        let none = detect(&Roots::under(bare.path()), None);
        assert!(none.value_notes(POWER_PROFILE, &wanted).is_empty());
        assert!(all.value_notes(X3D_MODE, &wanted).is_empty());
    }

    #[test]
    fn only_level_3_caches_count_and_cpus_come_in_numeric_order() {
        let dir = tree(
            "caches",
            &[
                ("sys/devices/system/cpu/cpu10/cache/index3/level", "3\n"),
                ("sys/devices/system/cpu/cpu10/cache/index3/size", "32768K\n"),
                (
                    "sys/devices/system/cpu/cpu10/cache/index3/shared_cpu_list",
                    "8-15\n",
                ),
                ("sys/devices/system/cpu/cpu2/cache/index2/level", "2\n"),
                ("sys/devices/system/cpu/cpu2/cache/index2/size", "1024K\n"),
                (
                    "sys/devices/system/cpu/cpu2/cache/index2/shared_cpu_list",
                    "2\n",
                ),
                ("sys/devices/system/cpu/cpu2/cache/index3/level", "3\n"),
                ("sys/devices/system/cpu/cpu2/cache/index3/size", "96M\n"),
                (
                    "sys/devices/system/cpu/cpu2/cache/index3/shared_cpu_list",
                    "0-7\n",
                ),
                ("sys/devices/system/cpu/cpufreq/placeholder", ""),
            ],
        );
        let caches = read_l3(&Roots::under(dir.path()));
        assert_eq!(
            caches,
            [
                L3Cache {
                    cpus: "0-7".to_string(),
                    size_kb: 98304
                },
                L3Cache {
                    cpus: "8-15".to_string(),
                    size_kb: 32768
                },
            ]
        );
    }

    #[test]
    fn kernel_releases_are_compared_by_major_and_minor() {
        assert_eq!(kernel_version("6.12.10-arch1-1"), Some((6, 12)));
        assert_eq!(kernel_version("7.3.6"), Some((7, 3)));
        assert_eq!(kernel_version("6.13"), Some((6, 13)));
        assert_eq!(kernel_version(""), None);
        assert!(
            (6, 12) < X3D_DRIVER_SINCE && (6, 13) >= X3D_DRIVER_SINCE && (7, 0) > X3D_DRIVER_SINCE
        );
    }

    #[test]
    fn the_json_has_stable_field_names() {
        let value: serde_json::Value = serde_json::from_str(&fixture("9950x3d").to_json()).unwrap();
        assert_eq!(value["cpu"]["x3d"], "some_cores");
        assert!(value["cpu"]["hybrid"].is_null());
        assert_eq!(value["cpu"]["l3_caches"][0]["size_kb"], 98304);
        assert_eq!(value["cpu"]["l3_caches"][0]["cpus"], "0-7,16-23");
        assert_eq!(value["cpu"]["bus_lock_detect"], true);
        let split = &value["settings"]["split_lock_mitigate"];
        assert_eq!(split["state"], "no_effect");
        assert_eq!(split["profile_key"], "disable_split_lock");
        assert!(split["reason"].is_string() && split["hint"].is_null());
        assert_eq!(value["settings"]["x3d_mode"]["state"], "applicable");
        assert_eq!(
            value["settings"]["power_profile"]["profile_key"],
            "power_profile"
        );

        let hybrid: serde_json::Value =
            serde_json::from_str(&fixture("intel-hybrid").to_json()).unwrap();
        assert_eq!(hybrid["cpu"]["hybrid"]["performance_cpus"], "0-15");
        assert_eq!(hybrid["cpu"]["hybrid"]["efficiency_cpus"], "16-19");
        assert!(hybrid["cpu"]["hybrid"]["low_power_cpus"].is_null());
        assert_eq!(hybrid["settings"]["x3d_mode"]["state"], "not_applicable");
    }

    #[test]
    fn the_description_names_every_setting_with_its_reason() {
        let text = fixture("7950x3d-no-driver").describe();
        assert!(
            text.contains("AMD Ryzen 9 7950X3D 16-Core Processor"),
            "{text}"
        );
        assert!(text.contains("98304 KiB on CPUs 0-7,16-23"), "{text}");
        assert!(
            text.contains("x3d_mode               not applicable  kernel 6.12.10"),
            "{text}"
        );
        assert!(text.contains("-> use kernel 6.13 or newer"), "{text}");
        assert!(fixture("intel-hybrid")
            .describe()
            .contains("performance cores on CPUs 0-15, efficiency cores on CPUs 16-19"));
    }

    #[test]
    fn only_settings_without_effect_are_to_be_left_alone() {
        let names = |fixture_name: &str| {
            fixture(fixture_name)
                .without_effect()
                .into_iter()
                .collect::<Vec<_>>()
        };
        // bus-lock detection only: the split-lock switch does nothing; both disks run the
        // I/O scheduler none, which ignores I/O priorities
        assert_eq!(names("9950x3d"), [IO_PRIORITY, SPLIT_LOCK]);
        // x3d_mode is not applicable there, which is a different thing: it cannot be read; the
        // hand-made trees have no disks, so no I/O scheduler could honour a priority
        assert_eq!(names("plain"), [IO_PRIORITY, SPLIT_LOCK]);
        assert_eq!(names("intel-hybrid"), [IO_PRIORITY]);
    }

    #[test]
    fn a_new_look_at_the_hardware_reports_only_what_changed() {
        // the X3D driver was loaded since the daemon started
        let before = two_ccds("before", "6.17.4\n", &[]);
        let after = two_ccds(
            "after",
            "6.17.4\n",
            &[(
                "sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00/amd_x3d_mode",
                "frequency\n",
            )],
        );
        assert_eq!(
            after.changes_since(&before),
            ["x3d_mode: now applicable on this machine: the kernel driver amd_x3d_vcache offers the switch between cache and frequency mode"]
        );
        assert!(after.changes_since(&after).is_empty());
        assert_eq!(before.changes_since(&after).len(), 1);
    }

    /// A fixture with `force_settings` holding these names.
    fn forced(fixture_name: &str, keys: &[&str]) -> Hardware {
        let mut hw = fixture(fixture_name);
        hw.force(&keys.iter().map(|key| key.to_string()).collect());
        hw
    }

    /// The start-up remark on a machine whose kernel has no sched_ext.
    const SCX_KERNEL_MISSING: &str = "sched_ext: not applicable on this machine: the kernel has no sched_ext, so no scheduler of scx_loader can run; use a kernel with sched_ext (Linux 6.12 or later, CONFIG_SCHED_CLASS_EXT)";

    /// The start-up remark of the development machine, whose disks run the scheduler none.
    const NONE_SCHEDULER: &str = "io_priority: no effect on this machine: no disk has an I/O scheduler that honours I/O priorities: nvme0n1, nvme1n1 (none); switch the disk the games are on to the bfq scheduler (kernel option CONFIG_IOSCHED_BFQ), for example with a udev rule: ACTION==\"add|change\", KERNEL==\"nvme[0-9]*n[0-9]*\", ATTR{queue/scheduler}=\"bfq\"; GameCore looks again when it is reloaded";

    /// The start-up remark of a hand-made tree, which has no process 1.
    const NO_SYSTEMD: &str = "cpu_weight: not applicable on this machine: the machine does not run systemd, which owns the CPU weight of a unit";

    /// The start-up remark of a hand-made tree, which has no disks.
    const NO_DISKS: &str = "io_priority: no effect on this machine: no disk with an I/O scheduler was found; switch the disk the games are on to the bfq scheduler (kernel option CONFIG_IOSCHED_BFQ), for example with a udev rule: ACTION==\"add|change\", KERNEL==\"nvme[0-9]*n[0-9]*\", ATTR{queue/scheduler}=\"bfq\"; GameCore looks again when it is reloaded";

    const BUS_LOCK_ONLY: &str = "this processor reports bus-lock detection only, for which the kernel warns but never slows a program down";

    #[test]
    fn a_forced_setting_without_effect_is_one_to_write() {
        let mut hw = forced("9950x3d", &["disable_split_lock"]);
        let split = &hw.settings[SPLIT_LOCK];
        // the detection still says what it found; forcing is noted next to it
        assert_eq!(split.state, State::NoEffect);
        assert!(split.forced);
        assert!(!hw.settings[X3D_MODE].forced);
        assert_eq!(
            hw.without_effect().into_iter().collect::<Vec<_>>(),
            [IO_PRIORITY]
        );
        assert_eq!(
            hw.remarks(),
            [
                (false, NONE_SCHEDULER.to_string()),
                (false, SCX_KERNEL_MISSING.to_string()),
                (
                    false,
                    format!("split_lock_mitigate: no effect on this machine, but written anyway (force_settings): {BUS_LOCK_ONLY}")
                )
            ]
        );
        assert_eq!(
            hw.changes_since(&fixture("9950x3d")),
            [format!("split_lock_mitigate: now no effect on this machine, but written anyway (force_settings): {BUS_LOCK_ONLY}")]
        );

        // the name is taken off the list again
        let before = hw.clone();
        hw.force(&BTreeSet::new());
        assert!(!hw.settings[SPLIT_LOCK].forced);
        assert_eq!(
            hw.without_effect().into_iter().collect::<Vec<_>>(),
            [IO_PRIORITY, SPLIT_LOCK]
        );
        assert_eq!(
            hw.changes_since(&before),
            [format!(
                "split_lock_mitigate: now no effect on this machine: {BUS_LOCK_ONLY}"
            )]
        );
    }

    #[test]
    fn a_setting_the_machine_lacks_cannot_be_forced() {
        let hw = forced("plain", &["x3d_mode"]);
        let x3d = &hw.settings[X3D_MODE];
        assert_eq!(x3d.state, State::NotApplicable);
        assert!(x3d.forced);
        // said as a warning, not passed over in silence
        assert!(hw.remarks().contains(&(
            true,
            "x3d_mode: not applicable on this machine and cannot be forced (force_settings): this is not an AMD X3D processor".to_string()
        )));
        // the split-lock switch is not on the list: left alone as before
        assert_eq!(
            hw.without_effect().into_iter().collect::<Vec<_>>(),
            [IO_PRIORITY, SPLIT_LOCK]
        );
    }

    #[test]
    fn forcing_a_setting_that_works_changes_nothing() {
        let plain = fixture("intel-hybrid");
        let hw = forced("intel-hybrid", &["disable_split_lock", "power_profile"]);
        assert!(hw.settings[POWER_PROFILE].forced);
        // the older name of the setting in a configuration means the same one
        let old = crate::config::Config::parse("force_settings = [\"performance\"]").unwrap();
        let mut by_old_name = fixture("intel-hybrid");
        by_old_name.force(&old.force_settings);
        assert!(by_old_name.settings[POWER_PROFILE].forced);
        assert_eq!(hw.settings[SPLIT_LOCK].state, State::Applicable);
        assert_eq!(hw.remarks(), plain.remarks());
        assert!(hw.changes_since(&plain).is_empty());
        assert_eq!(hw.without_effect(), plain.without_effect());
    }

    #[test]
    fn forcing_shows_in_the_description_the_json_and_the_notes() {
        let hw = forced("plain", &["x3d_mode", "disable_split_lock"]);
        let text = hw.describe();
        assert!(
            text.contains("-> listed in force_settings: written anyway\n"),
            "{text}"
        );
        assert!(
            text.contains("-> listed in force_settings, but a setting the machine does not have cannot be forced\n"),
            "{text}"
        );
        assert!(!fixture("plain").describe().contains("force_settings"));

        let value: serde_json::Value = serde_json::from_str(&hw.to_json()).unwrap();
        assert_eq!(value["settings"]["split_lock_mitigate"]["forced"], true);
        assert_eq!(
            value["settings"]["split_lock_mitigate"]["state"],
            "no_effect"
        );
        assert_eq!(value["settings"]["x3d_mode"]["forced"], true);
        assert_eq!(value["settings"]["power_profile"]["forced"], false);

        // check: what forcing does here, whether or not a profile uses the setting ...
        let mut used: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        assert_eq!(
            hw.notes(&used),
            [
                "note: force_settings: disable_split_lock is written on this machine although the detection sees no effect: this processor reports no split-lock detection, so the kernel never slows a program down for it",
                "note: force_settings: x3d_mode cannot be forced on this machine, it is not applicable: this is not an AMD X3D processor",
            ]
        );
        // ... and a profile using the forced one is no longer told that it is not written
        used.insert(SPLIT_LOCK, vec!["[default]".to_string()]);
        used.insert(X3D_MODE, vec!["[default]".to_string()]);
        let notes = hw.notes(&used);
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(
            !notes.iter().any(|note| note.contains("not written")),
            "{notes:?}"
        );
        assert!(notes[2].starts_with("note: x3d_mode (set by [default]) is not applicable"));
    }

    #[test]
    fn the_log_names_what_does_not_fit_with_reason_and_remedy() {
        assert_eq!(
            fixture("7950x3d-no-driver").remarks(),
            [
                (false, NO_SYSTEMD.to_string()),
                (false, NO_DISKS.to_string()),
                (false, SCX_KERNEL_MISSING.to_string()),
                (false, "split_lock_mitigate: no effect on this machine: this processor reports no split-lock detection, so the kernel never slows a program down for it".to_string()),
                (false, "x3d_mode: not applicable on this machine: kernel 6.12.10 is older than 6.13, which brought the driver amd_x3d_vcache; use kernel 6.13 or newer".to_string()),
            ]
        );
        // the hybrid machine lacks the X3D switch and, in its hand-made tree, sched_ext and disks
        let hybrid = fixture("intel-hybrid").remarks();
        assert_eq!(hybrid.len(), 4, "{hybrid:?}");
        assert_eq!(hybrid[0].1, NO_SYSTEMD);
        assert_eq!(hybrid[1].1, NO_DISKS);
        assert_eq!(hybrid[2].1, SCX_KERNEL_MISSING);
    }

    #[test]
    fn a_profile_using_a_setting_that_does_not_fit_gets_a_note() {
        let hw = fixture("plain");
        let mut used: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        used.insert(
            X3D_MODE,
            vec!["[default]".to_string(), "[games.427520]".to_string()],
        );
        used.insert(SPLIT_LOCK, vec!["[default]".to_string()]);
        used.insert(POWER_PROFILE, vec!["[default]".to_string()]);
        let notes = hw.notes(&used);
        assert_eq!(notes.len(), 2, "{notes:?}");
        // in the order of the settings: split_lock_mitigate before x3d_mode
        assert!(
            notes[0].starts_with(
                "note: disable_split_lock (set by [default]) has no effect on this machine and is not written here: "
            ),
            "{}",
            notes[0]
        );
        assert_eq!(
            notes[1],
            "note: x3d_mode (set by [default], [games.427520]) is not applicable on this machine and is skipped here: this is not an AMD X3D processor"
        );
        // nobody uses it: nothing to say
        assert!(hw.notes(&BTreeMap::new()).is_empty());
        // everything fits: nothing to say either
        used.remove(SPLIT_LOCK);
        assert!(fixture("9950x3d").notes(&used).is_empty());
    }

    fn scx_offer() -> ScxOffer {
        let modes = |list: &[&str]| list.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        ScxOffer {
            schedulers: vec![
                "scx_bpfland".to_string(),
                "scx_lavd".to_string(),
                "scx_rusty".to_string(),
            ],
            modes: [
                (
                    "scx_bpfland",
                    modes(&["auto", "gaming", "powersave", "lowlatency", "server"]),
                ),
                ("scx_lavd", modes(&["auto", "gaming"])),
                ("scx_rusty", modes(&["auto"])),
            ]
            .into_iter()
            .map(|(name, modes)| (name.to_string(), modes))
            .collect(),
            not_installed: Vec::new(),
        }
    }

    #[test]
    fn a_scheduler_scx_loader_lists_but_cannot_find_is_not_offered() {
        let kernel = tree(
            "scx-missing-program",
            &[("sys/kernel/sched_ext/state", "disabled\n")],
        );
        let offer = ScxOffer {
            schedulers: vec!["scx_lavd".to_string()],
            not_installed: vec!["scx_bpfland".to_string(), "scx_rusty".to_string()],
            ..scx_offer()
        };
        let hw = detect_with(&Roots::under(kernel.path()), None, Some(offer));
        let setting = &hw.settings[SCHED_EXT];
        assert_eq!(setting.state, State::Applicable);
        assert_eq!(
            setting.values.as_deref(),
            Some(&["scx_lavd".to_string()][..])
        );
        assert_eq!(
            setting.not_installed.as_deref(),
            Some(&["scx_bpfland".to_string(), "scx_rusty".to_string()][..])
        );
        let text = hw.describe();
        assert!(text.contains("-> offers: scx_lavd\n"), "{text}");
        assert!(
            text.contains("-> not installed, not offered: scx_bpfland, scx_rusty"),
            "{text}"
        );
        // the modes only of what is offered
        assert!(!setting.modes.as_ref().unwrap().contains_key("scx_rusty"));

        // check: the profile that names one that is not installed
        let mut wanted = BTreeMap::new();
        wanted.insert("scx_rusty".to_string(), vec!["game \"a\"".to_string()]);
        assert_eq!(
            hw.value_notes(SCHED_EXT, &wanted),
            [
                "note: scx_scheduler = \"scx_rusty\" (set by game \"a\") is not available here: \
              scx_rusty is not installed where scx_loader looks for it"
            ]
        );
        // forced, it is handed to scx_loader all the same: nothing to note
        let mut forced = hw.clone();
        forced.force(&["scx_scheduler".to_string()].into());
        assert!(forced.value_notes(SCHED_EXT, &wanted).is_empty());
        assert_eq!(forced.forced_settings(), [SCHED_EXT.to_string()].into());

        // none of them installed: nothing to start
        let none = ScxOffer {
            schedulers: Vec::new(),
            not_installed: vec!["scx_lavd".to_string()],
            ..scx_offer()
        };
        let setting =
            &detect_with(&Roots::under(kernel.path()), None, Some(none)).settings[SCHED_EXT];
        assert_eq!(setting.state, State::NotApplicable);
        assert_eq!(
            setting.reason,
            "none of the schedulers scx_loader knows is installed where it looks for them"
        );
        assert!(setting.hint.as_deref().unwrap().contains("schedsPackages"));
    }

    #[test]
    fn scx_service_is_named_and_gamecore_switches_nothing_while_it_runs() {
        let kernel = tree(
            "scx-service",
            &[("sys/kernel/sched_ext/state", "enabled\n")],
        );
        let roots = Roots::under(kernel.path());
        let look = |service, loader, offer: Option<ScxOffer>| ScxLook {
            offer,
            service,
            loader,
            loader_ran: true,
        };

        // only scx.service: what `gamecore hardware` says
        let hw = detect_found(&roots, None, look(ScxService::Running, false, None));
        let setting = &hw.settings[SCHED_EXT];
        assert_eq!(setting.state, State::NotApplicable);
        assert_eq!(setting.values.as_deref(), Some(&[][..]));
        let text = hw.describe();
        assert!(
            text.contains(
                "sched_ext              not applicable  schedulers are managed by scx.service \
                 (scxcli), GameCore switches them only through scx_loader"
            ),
            "{text}"
        );
        // and what the daemon says when it starts
        let remark = hw
            .remarks()
            .into_iter()
            .map(|(_, line)| line)
            .find(|line| line.starts_with("sched_ext:"))
            .unwrap();
        assert!(
            remark.starts_with(
                "sched_ext: not applicable on this machine: schedulers are managed by \
                 scx.service (scxcli), GameCore switches them only through scx_loader; to let \
                 GameCore switch per game, install scx_loader"
            ),
            "{remark}"
        );
        let hint = setting.hint.as_deref().unwrap();
        assert!(hint.contains("install scx_loader"), "{hint}");
        assert!(hint.contains("scxcli start default"), "{hint}");
        assert!(hint.contains("leave scx_scheduler out"), "{hint}");

        // scx_loader too: two programs that start schedulers, and GameCore switches nothing
        let both = detect_found(&roots, None, look(ScxService::Running, true, None));
        let setting = &both.settings[SCHED_EXT];
        assert_eq!(setting.state, State::NotApplicable);
        assert!(
            setting
                .reason
                .starts_with("two programs start sched_ext schedulers here: scx.service runs one"),
            "{}",
            setting.reason
        );
        assert!(setting
            .hint
            .as_deref()
            .unwrap()
            .starts_with("use one of the two"));

        // scx.service installed and stopped, no scx_loader: the same words
        let stopped = detect_found(&roots, None, look(ScxService::Stopped, false, None));
        assert_eq!(
            stopped.settings[SCHED_EXT].reason,
            "schedulers are managed by scx.service (scxcli), GameCore switches them only \
             through scx_loader"
        );

        // stopped next to scx_loader: scx_loader switches, and what scx.service would do is said
        let free = detect_found(
            &roots,
            None,
            look(ScxService::Stopped, false, Some(scx_offer())),
        );
        let setting = &free.settings[SCHED_EXT];
        assert_eq!(setting.state, State::Applicable);
        assert!(
            setting
                .reason
                .contains("while it runs, GameCore switches nothing"),
            "{}",
            setting.reason
        );

        // scx_loader as it was before GameCore asked: running, or started by the question
        let reason = |loader_ran| {
            let look = ScxLook {
                loader_ran,
                ..look(ScxService::Missing, false, Some(scx_offer()))
            };
            detect_found(&roots, None, look).settings[SCHED_EXT]
                .reason
                .clone()
        };
        assert_eq!(
            reason(true),
            "scx_loader is running; it starts the sched_ext scheduler a profile names"
        );
        assert_eq!(
            reason(false),
            "scx_loader is available (started through D-Bus when needed); it starts the \
             sched_ext scheduler a profile names"
        );

        // without scx.service nothing changes
        assert_eq!(
            detect_found(
                &roots,
                None,
                ScxLook {
                    loader_ran: false,
                    ..look(ScxService::Missing, false, None)
                }
            ),
            detect_with(&roots, None, None)
        );
    }

    #[test]
    fn the_sched_ext_scheduler_needs_the_kernel_and_scx_loader_and_offers_what_scx_loader_lists() {
        let kernel = tree(
            "scx-kernel",
            &[("sys/kernel/sched_ext/state", "disabled\n")],
        );
        let bare = tree("scx-bare", &[]);
        let scx = |dir: &TempDir, offer: Option<ScxOffer>| {
            detect_with(&Roots::under(dir.path()), None, offer).settings[SCHED_EXT].clone()
        };

        let setting = scx(&kernel, Some(scx_offer()));
        assert_eq!(setting.state, State::Applicable);
        assert_eq!(setting.profile_key, "scx_scheduler");
        assert_eq!(
            setting.values.as_deref(),
            Some(
                &[
                    "scx_bpfland".to_string(),
                    "scx_lavd".to_string(),
                    "scx_rusty".to_string()
                ][..]
            )
        );
        assert_eq!(
            setting.modes.as_ref().unwrap()["scx_lavd"],
            ["auto", "gaming"]
        );
        let json = serde_json::to_value(&setting).unwrap();
        assert_eq!(json["modes"]["scx_rusty"], serde_json::json!(["auto"]));
        assert_eq!(json["values"][1], "scx_lavd");

        // no scx_loader on the bus
        let setting = scx(&kernel, None);
        assert_eq!(setting.state, State::NotApplicable);
        assert!(setting.reason.contains("scx_loader"), "{}", setting.reason);
        assert!(setting.hint.as_deref().unwrap().contains("scx_loader"));
        assert_eq!(setting.values.as_deref(), Some(&[][..]));
        // a kernel without sched_ext: scx_loader would have nothing to start a scheduler on
        for offer in [Some(scx_offer()), None] {
            let setting = scx(&bare, offer);
            assert_eq!(setting.state, State::NotApplicable);
            assert!(setting.reason.contains("sched_ext"), "{}", setting.reason);
            assert!(setting.hint.as_deref().unwrap().contains("6.12"));
        }
        // the other settings are not touched by it
        assert_eq!(
            detect(&Roots::under(kernel.path()), None).settings.len(),
            10
        );

        let text = detect_with(&Roots::under(kernel.path()), None, Some(scx_offer())).describe();
        assert!(
            text.contains("-> offers: scx_bpfland, scx_lavd, scx_rusty"),
            "{text}"
        );
        assert!(
            text.contains(
                "-> modes with arguments of their own: scx_bpfland: gaming, powersave, \
                 lowlatency, server; scx_lavd: gaming"
            ),
            "{text}"
        );
    }

    #[test]
    fn check_notes_a_scheduler_scx_loader_does_not_list_and_a_mode_without_arguments() {
        let kernel = tree("scx-notes", &[("sys/kernel/sched_ext/state", "disabled\n")]);
        let hw = detect_with(&Roots::under(kernel.path()), None, Some(scx_offer()));
        let who = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let mut wanted = BTreeMap::new();
        wanted.insert("scx_lavd".to_string(), who(&["[default]"]));
        wanted.insert("scx_cake".to_string(), who(&["game \"a\""]));
        assert_eq!(
            hw.value_notes(SCHED_EXT, &wanted),
            ["note: scx_scheduler = \"scx_cake\" (set by game \"a\") is skipped on this machine, \
              which offers only scx_bpfland, scx_lavd, scx_rusty: scx_loader is available \
              (started through D-Bus when needed); it starts the sched_ext scheduler a profile \
              names"]
        );

        let mut modes = BTreeMap::new();
        modes.insert(
            ("scx_lavd".to_string(), "gaming".to_string()),
            who(&["[default]"]),
        );
        modes.insert(
            ("scx_rusty".to_string(), "gaming".to_string()),
            who(&["game \"b\""]),
        );
        modes.insert(
            ("scx_rusty".to_string(), "auto".to_string()),
            who(&["game \"c\""]),
        );
        // a scheduler that is not offered has its note above
        modes.insert(
            ("scx_cake".to_string(), "server".to_string()),
            who(&["game \"a\""]),
        );
        assert_eq!(
            hw.mode_notes(&modes),
            ["note: scx_mode = \"gaming\" with scx_scheduler = \"scx_rusty\" (set by game \"b\") \
              is not a mode of scx_rusty in scx_loader on this machine: scx_rusty runs in auto \
              here"]
        );
        // where the setting is not there, `notes` says so; nothing about modes
        let bare = tree("scx-notes-bare", &[]);
        assert!(detect(&Roots::under(bare.path()), None)
            .mode_notes(&modes)
            .is_empty());
    }

    #[test]
    fn the_sched_ext_offer_is_read_again_once_it_is_a_few_seconds_old() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        let kernel = tree("scx-fresh", &[("sys/kernel/sched_ext/state", "disabled\n")]);
        let roots = || Roots::under(kernel.path());
        let mut hw = detect_with(&roots(), None, Some(scx_offer()));
        hw.force(&["scx_scheduler".to_string()].into());
        // scx_loader restarted with gaming arguments for scx_rusty
        let offer = Rc::new(RefCell::new(Some(scx_offer())));
        offer.borrow_mut().as_mut().unwrap().modes.insert(
            "scx_rusty".to_string(),
            vec!["auto".to_string(), "gaming".to_string()],
        );
        let asked = Rc::new(RefCell::new(0));
        let look = {
            let (offer, asked) = (offer.clone(), asked.clone());
            Box::new(move || {
                *asked.borrow_mut() += 1;
                offer.borrow().clone().into()
            })
        };
        let mut fresh = ScxFresh::with(look, roots());
        let start = Instant::now();
        fresh.seen(start);
        // just read: nothing asked
        assert!(fresh
            .refresh(&mut hw, start + Duration::from_secs(4))
            .is_empty());
        assert_eq!(*asked.borrow(), 0);
        let rusty =
            |hw: &Hardware| hw.settings[SCHED_EXT].modes.as_ref().unwrap()["scx_rusty"].clone();
        assert_eq!(rusty(&hw), ["auto"]);
        let later = start + ScxFresh::MAX_AGE;
        assert_eq!(
            fresh.refresh(&mut hw, later),
            [
                "sched_ext: scx_loader offers now scx_bpfland (gaming, powersave, lowlatency, \
              server), scx_lavd (gaming), scx_rusty (gaming)"
            ]
        );
        assert_eq!(rusty(&hw), ["auto", "gaming"]);
        assert!(hw.settings[SCHED_EXT].forced, "what is forced stays");
        // the same offer again: nothing to say
        assert!(fresh.refresh(&mut hw, later + ScxFresh::MAX_AGE).is_empty());
        assert_eq!(*asked.borrow(), 2);
        // scx_loader gone: not applicable, with the reason
        *offer.borrow_mut() = None;
        let gone = fresh.refresh(&mut hw, later + ScxFresh::MAX_AGE * 2);
        assert_eq!(gone.len(), 1);
        assert!(
            gone[0].starts_with("sched_ext: now not applicable"),
            "{gone:?}"
        );
        // one that never changes is never read
        let mut never = ScxFresh::never();
        let before = hw.clone();
        assert!(never.refresh(&mut hw, later).is_empty());
        assert_eq!(hw, before);
    }

    #[test]
    fn nice_counts_where_the_kernel_shares_the_cpu_by_nice() {
        let nice = |files: &[(&str, &str)]| {
            let mut all = vec![("proc/cpuinfo", AMD)];
            all.extend_from_slice(files);
            let dir = tree("nice", &all);
            detect(&Roots::under(dir.path()), None).settings[NICE].clone()
        };
        // the development machine: systemd has the cpu controller on, autogroups do nothing
        let hw = fixture("9950x3d");
        assert_eq!(state(&hw, NICE), State::Applicable);
        assert!(
            hw.settings[NICE].reason.contains("its cgroup"),
            "{}",
            hw.settings[NICE].reason
        );
        let cgroup = nice(&[
            ("proc/sys/kernel/sched_autogroup_enabled", "1\n"),
            (
                "sys/fs/cgroup/cgroup.subtree_control",
                "cpuset cpu io memory pids\n",
            ),
        ]);
        assert_eq!(cgroup.state, State::Applicable);
        // no cpu controller: the session decides first, and GameCore does not set it
        let autogroup = nice(&[
            ("proc/sys/kernel/sched_autogroup_enabled", "1\n"),
            ("sys/fs/cgroup/cgroup.subtree_control", "memory pids\n"),
        ]);
        assert_eq!(autogroup.state, State::NoEffect);
        assert!(autogroup.reason.contains("sched_autogroup_enabled = 1"));
        assert!(autogroup.hint.as_deref().unwrap().contains("noautogroup"));
        let neither = nice(&[("proc/sys/kernel/sched_autogroup_enabled", "0\n")]);
        assert_eq!(neither.state, State::Applicable);
        assert!(neither.reason.contains("every other program"));
    }

    #[test]
    fn the_io_priority_needs_a_scheduler_that_honours_it() {
        let io = |disks: &[(&str, &str)]| {
            let mut files = vec![("proc/cpuinfo".to_string(), AMD.to_string())];
            for (disk, scheduler) in disks {
                files.push((
                    format!("sys/block/{disk}/queue/scheduler"),
                    format!("{scheduler}\n"),
                ));
            }
            let files: Vec<(&str, &str)> = files
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str()))
                .collect();
            let dir = tree("io", &files);
            detect(&Roots::under(dir.path()), None).settings[IO_PRIORITY].clone()
        };
        let hw = fixture("9950x3d");
        assert_eq!(state(&hw, IO_PRIORITY), State::NoEffect);
        assert!(hw.settings[IO_PRIORITY]
            .reason
            .contains("nvme0n1, nvme1n1 (none)"));
        let bfq = io(&[
            ("sda", "mq-deadline kyber [bfq] none"),
            ("nvme0n1", "[none] mq-deadline kyber bfq"),
            ("zram0", ""),
            ("loop0", "[none] mq-deadline"),
        ]);
        assert_eq!(bfq.state, State::Applicable);
        assert_eq!(
            bfq.reason,
            "the I/O scheduler bfq on sda honours class and level; not on nvme0n1 (none), whose \
             scheduler ignores it"
        );
        let deadline = io(&[("vda", "[mq-deadline] kyber none")]);
        assert_eq!(deadline.state, State::Applicable);
        assert!(deadline
            .reason
            .contains("the class (realtime, best-effort, idle) but not the level"));
        let kyber = io(&[("sda", "mq-deadline [kyber] bfq none")]);
        assert_eq!(kyber.state, State::NoEffect);
        assert!(kyber.hint.as_deref().unwrap().contains("bfq"));
    }

    #[test]
    fn the_cores_to_pin_to_are_named_by_what_the_processor_has() {
        let x3d = fixture("9950x3d");
        let pin = &x3d.settings[PIN_CORES];
        assert_eq!(pin.state, State::Applicable);
        assert_eq!(pin.values.as_deref(), Some(&["cache".to_string()][..]));
        assert_eq!(pin.sets.as_ref().unwrap()["cache"], "0-7,16-23");
        assert!(pin.reason.contains("only ranks the cores"));
        assert_eq!(x3d.core_sets().online.unwrap().to_string(), "0-31");
        assert!(
            x3d.describe().contains("-> cache: CPUs 0-7,16-23"),
            "{}",
            x3d.describe()
        );
        // Intel hybrid: the performance cores, from the cpu_core PMU
        let hybrid = fixture("intel-hybrid");
        let sets = hybrid.settings[PIN_CORES].sets.clone().unwrap();
        assert_eq!(sets.keys().collect::<Vec<_>>(), ["p-cores"]);
        assert_eq!(
            sets["p-cores"],
            hybrid.cpu.hybrid.as_ref().unwrap().performance_cpus
        );
        // whoever made it: unequal L3 caches are enough for "cache"
        let intel = tree(
            "bllc",
            &[
                ("proc/cpuinfo", "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Intel(R) Core(TM) Ultra 9\n"),
                (CCD0.0, "3\n"),
                (CCD0.1, "147456K\n"),
                (CCD0.2, "0-11\n"),
                (CCD1.0, "3\n"),
                (CCD1.1, "36864K\n"),
                (CCD1.2, "12-23\n"),
            ],
        );
        let intel = detect(&Roots::under(intel.path()), None);
        assert_eq!(intel.cpu.x3d, X3d::None);
        assert_eq!(intel.core_sets().cache.unwrap().to_string(), "0-11");
        // nothing to choose on a plain processor; a list still works
        let plain = fixture("plain");
        assert_eq!(plain.settings[PIN_CORES].values.as_deref(), Some(&[][..]));
        let mut wanted = BTreeMap::new();
        wanted.insert("cache".to_string(), vec!["game \"a.exe\"".to_string()]);
        wanted.insert("0-3".to_string(), vec!["game \"b.exe\"".to_string()]);
        wanted.insert("p-cores".to_string(), vec!["game \"c.exe\"".to_string()]);
        let notes = plain.pin_notes(&wanted);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].starts_with("note: pin_cores = \"cache\" (set by game \"a.exe\") is skipped on this machine: every L3 cache"), "{notes:?}");
        assert!(
            notes[1].contains("no performance and efficiency cores"),
            "{notes:?}"
        );
        // CPUs that are not online
        let wanted = BTreeMap::from([("30-40".to_string(), vec!["game \"d.exe\"".to_string()])]);
        assert!(x3d.pin_notes(&wanted)[0].contains("CPU 32-40 is not online"));
    }

    #[test]
    fn a_running_ananicy_cpp_is_shown_with_the_games_its_rules_name() {
        let dir = tree(
            "ananicy-hw",
            &[
                ("proc/cpuinfo", AMD),
                ("proc/812/comm", "ananicy-cpp\n"),
                ("etc/ananicy.d/ananicy.conf", "x3d_mode = cache\n"),
                (
                    "etc/ananicy.d/00-default/games.rules",
                    "{\"name\": \"Wow.exe\", \"nice\": -2, \"cpuset\": \"x3d-cache\"}\n",
                ),
            ],
        );
        let roots = Roots::under(dir.path());
        let mut hw = detect_tree(&roots);
        let info = hw.ananicy.clone().unwrap();
        assert_eq!((info.pid, info.rules, info.broken), (812, 1, 0));
        assert_eq!(info.x3d_mode.as_deref(), Some("cache"));
        let ananicy = crate::ananicy::find(&roots.proc, &dir.path().join("etc"));
        hw.ananicy_games(
            ananicy.as_ref(),
            &[
                "wow.exe".to_string(),
                "427520".to_string(),
                "other.exe".to_string(),
            ],
        );
        let games = &hw.ananicy.as_ref().unwrap().games;
        assert_eq!(games.keys().collect::<Vec<_>>(), ["wow.exe"]);
        assert_eq!(
            games["wow.exe"].keys().collect::<Vec<_>>(),
            ["nice", "pin_cores"]
        );
        let text = hw.describe();
        assert!(
            text.contains("Ananicy:  ananicy-cpp runs (pid 812), 1 rule in "),
            "{text}"
        );
        assert!(
            text.contains("          for wow.exe: nice, pin_cores\n"),
            "{text}"
        );
        assert!(
            text.contains("it sets x3d_mode = cache when it starts"),
            "{text}"
        );
        let json: serde_json::Value = serde_json::from_str(&hw.to_json()).unwrap();
        assert_eq!(
            json["ananicy"]["games"]["wow.exe"]["nice"]
                .as_str()
                .map(|r| r.starts_with("ananicy-cpp sets this for Wow.exe")),
            Some(true)
        );
        // none runs: nothing said
        assert!(fixture("plain").ananicy.is_none());
        assert!(!fixture("plain").describe().contains("Ananicy"));
    }
}
