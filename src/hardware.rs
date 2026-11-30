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
    Knob, PowerProfileKnob, ScxKnob, GOVERNOR_ONLY, POWER_PROFILE, SCHED_EXT, SPLIT_LOCK, X3D_MODE,
};
use crate::profile::PowerProfile;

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
    let mut scx = ScxKnob::default();
    let offer = scx.loader().ok().map(|loader| {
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
    });
    detect_with(&Roots::system(), profiles, offer)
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
    let cpu = read_cpu(roots);
    let mut settings = BTreeMap::new();
    settings.insert(X3D_MODE.to_string(), x3d_setting(roots, &cpu));
    settings.insert(SPLIT_LOCK.to_string(), split_lock_setting(roots, &cpu));
    settings.insert(
        POWER_PROFILE.to_string(),
        power_setting(roots, power_profiles),
    );
    settings.insert(SCHED_EXT.to_string(), scx_setting(roots, scx));
    Hardware { cpu, settings }
}

impl Hardware {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The settings that are there but do nothing on this machine. The daemon does not write
    /// them. (A setting that is not applicable needs no such list: it cannot be read, and what
    /// cannot be read is skipped anyway - and picked up as soon as it appears.)
    pub fn without_effect(&self) -> BTreeSet<String> {
        self.settings
            .iter()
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
        out
    }

    /// What `gamecore check` says about settings profiles use although they do not fit this
    /// machine, and about settings the configuration forces. `used`: per setting, the profiles
    /// that set it. Notes, never errors: one configuration is shared between machines.
    pub fn notes(&self, used: &BTreeMap<&str, Vec<String>>) -> Vec<String> {
        let mut notes = Vec::new();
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
    /// What `gamecore check` says about modes profiles ask for that scx_loader has no
    /// arguments of its own for with the scheduler they go with. The value is set all the same:
    /// scx_loader then runs the scheduler with its own defaults. `wanted`: per (scheduler,
    /// mode), the profiles that ask for it.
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
                     is set, but scx_loader has no arguments of its own for that mode: \
                     {scheduler} runs with its own defaults, as in auto",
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
/// on the system bus. `scx`: what scx_loader offers; None: it does not answer.
fn scx_setting(roots: &Roots, scx: Option<ScxOffer>) -> Setting {
    let setting = |state, reason: &str| Setting::new("scx_scheduler", state, reason).values(&[]);
    if !roots.sys.join("kernel/sched_ext").is_dir() {
        return setting(
            State::NotApplicable,
            "the kernel has no sched_ext, so no scheduler of scx_loader can run",
        )
        .hint("use a kernel with sched_ext (Linux 6.12 or later, CONFIG_SCHED_CLASS_EXT)");
    }
    let Some(offer) = scx else {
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
    let mut found = setting(
        State::Applicable,
        "scx_loader is running; it starts the sched_ext scheduler a profile names",
    )
    .values(&names);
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
        // bus-lock detection only: the split-lock switch does nothing
        assert_eq!(names("9950x3d"), [SPLIT_LOCK]);
        // x3d_mode is not applicable there, which is a different thing: it cannot be read
        assert_eq!(names("plain"), [SPLIT_LOCK]);
        assert!(names("intel-hybrid").is_empty());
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

    const BUS_LOCK_ONLY: &str = "this processor reports bus-lock detection only, for which the kernel warns but never slows a program down";

    #[test]
    fn a_forced_setting_without_effect_is_one_to_write() {
        let mut hw = forced("9950x3d", &["disable_split_lock"]);
        let split = &hw.settings[SPLIT_LOCK];
        // the detection still says what it found; forcing is noted next to it
        assert_eq!(split.state, State::NoEffect);
        assert!(split.forced);
        assert!(!hw.settings[X3D_MODE].forced);
        assert!(hw.without_effect().is_empty());
        assert_eq!(
            hw.remarks(),
            [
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
            [SPLIT_LOCK]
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
            [SPLIT_LOCK]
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
                (false, SCX_KERNEL_MISSING.to_string()),
                (false, "split_lock_mitigate: no effect on this machine: this processor reports no split-lock detection, so the kernel never slows a program down for it".to_string()),
                (false, "x3d_mode: not applicable on this machine: kernel 6.12.10 is older than 6.13, which brought the driver amd_x3d_vcache; use kernel 6.13 or newer".to_string()),
            ]
        );
        // the hybrid machine lacks the X3D switch and, in its captured tree, sched_ext
        let hybrid = fixture("intel-hybrid").remarks();
        assert_eq!(hybrid.len(), 2, "{hybrid:?}");
        assert_eq!(hybrid[0].1, SCX_KERNEL_MISSING);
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
        assert_eq!(detect(&Roots::under(kernel.path()), None).settings.len(), 4);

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
              which offers only scx_bpfland, scx_lavd, scx_rusty: scx_loader is running; it \
              starts the sched_ext scheduler a profile names"]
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
              is set, but scx_loader has no arguments of its own for that mode: scx_rusty runs \
              with its own defaults, as in auto"]
        );
        // where the setting is not there, `notes` says so; nothing about modes
        let bare = tree("scx-notes-bare", &[]);
        assert!(detect(&Roots::under(bare.path()), None)
            .mode_notes(&modes)
            .is_empty());
    }
}
