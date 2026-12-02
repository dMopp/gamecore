//! Optimisation advice (`gamecore advice`): what else on this machine could be set up for
//! games, beyond the settings GameCore switches itself.
//!
//! Advice only. Every check reads `/proc`, `/sys`, `/dev` and `/etc/os-release` and changes
//! nothing. The checks run in the process of whoever asks – the command line or the window, as
//! the playing user – because some of them are about that user: may they open `/dev/ntsync`,
//! what is their file limit, is theirs a Wayland session. The root daemon runs none of them.
//!
//! Every tip names a source for the claim that it helps; a tip without one is not shipped.
//! What decides whether a GameCore setting works (the X3D driver, split-lock detection, the
//! power profile) is `gamecore hardware`, not a tip.

#[cfg(feature = "measure")]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(feature = "measure")]
use crate::measure::{self, Record};

/// Where the checks read the machine. A test points them at a tree in `tests/fixtures/advice`.
pub struct Roots {
    pub sys: PathBuf,
    pub proc: PathBuf,
    pub dev: PathBuf,
    /// The first of these that exists is read (os-release(5): `/etc`, then `/usr/lib`).
    pub os_release: Vec<PathBuf>,
}

impl Roots {
    pub fn system() -> Roots {
        Roots {
            sys: PathBuf::from("/sys"),
            proc: PathBuf::from("/proc"),
            dev: PathBuf::from("/dev"),
            os_release: vec![
                PathBuf::from("/etc/os-release"),
                PathBuf::from("/usr/lib/os-release"),
            ],
        }
    }

    /// A tree that holds `sys/`, `proc/`, `dev/` and `etc/os-release`.
    pub fn under(root: &Path) -> Roots {
        Roots {
            sys: root.join("sys"),
            proc: root.join("proc"),
            dev: root.join("dev"),
            os_release: vec![root.join("etc/os-release")],
        }
    }
}

/// What only the asking user's own process can tell.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    /// The hard limit for open files (`RLIMIT_NOFILE`); `u64::MAX` for unlimited.
    pub nofile_hard: Option<u64>,
    /// The process runs in a Wayland session.
    pub wayland: bool,
    /// Where MangoHud was found for this user: its program or its Vulkan layer.
    #[cfg(feature = "measure")]
    pub mangohud: Option<String>,
    /// Steam as a Flatpak, with or without MangoHud's Flatpak extension.
    #[cfg(feature = "measure")]
    pub flatpak_steam: Option<crate::measure::flatpak::Steam>,
    /// The user's results of `gamecore measure`, or why they cannot be read.
    #[cfg(feature = "measure")]
    pub measurements: Result<Vec<Record>, String>,
    /// The effective profile of every game measured, as the running daemon has it
    /// (`profiles.effective`), by game key; empty without a daemon.
    #[cfg(feature = "measure")]
    pub effective: BTreeMap<String, serde_json::Value>,
}

impl User {
    pub fn current() -> User {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit(2) only writes into the struct it is given.
        let read = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0;
        // RLIM_INFINITY is u64::MAX, which stands for unlimited here as well
        let nofile_hard = read.then_some(limit.rlim_max);
        let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty());
        #[cfg(feature = "measure")]
        let measurements = match crate::measure::records_path() {
            Some(path) => crate::measure::read_records(&path),
            None => Ok(Vec::new()),
        };
        User {
            nofile_hard,
            wayland,
            #[cfg(feature = "measure")]
            mangohud: find_mangohud(),
            #[cfg(feature = "measure")]
            flatpak_steam: std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .and_then(|home| crate::measure::flatpak::find(Path::new("/"), Path::new(&home))),
            #[cfg(feature = "measure")]
            measurements,
            #[cfg(feature = "measure")]
            effective: BTreeMap::new(),
        }
    }
}

#[cfg(feature = "measure")]
/// MangoHud for the user who asks: the `mangohud` program in their `PATH`, or the manifest of
/// its Vulkan layer where the Vulkan loader looks for implicit layers (`XDG_DATA_HOME`,
/// `XDG_DATA_DIRS`, `/etc`, NixOS's system profile). Its Flatpak extension, for Steam as a
/// Flatpak, is `flatpak::Steam::extension`.
fn find_mangohud() -> Option<String> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = env("HOME").map(PathBuf::from);
    let program = env("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join("mangohud"))
        .find(|path| path.is_file());
    if let Some(program) = program {
        return Some(program.display().to_string());
    }
    let data_home = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let data_dirs: Vec<PathBuf> = env("XDG_DATA_DIRS")
        .map(|dirs| std::env::split_paths(&dirs).collect())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        });
    let layers = data_home
        .into_iter()
        .chain(data_dirs)
        .chain([
            PathBuf::from("/etc"),
            PathBuf::from("/run/current-system/sw/share"),
        ])
        .map(|dir| dir.join("vulkan/implicit_layer.d"));
    for dir in layers {
        let found = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .find(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                name.starts_with("mangohud") && name.ends_with(".json")
            });
        if let Some(entry) = found {
            return Some(entry.path().display().to_string());
        }
    }
    None
}

/// The families the remedies are written for, chosen by `ID` and `ID_LIKE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Nixos,
    /// CachyOS, Garuda, EndeavourOS, Manjaro.
    Arch,
    /// Nobara, Bazzite.
    Fedora,
    /// Ubuntu, PikaOS.
    Debian,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Distribution {
    pub id: String,
    pub name: String,
    pub family: Family,
    /// An image-based Fedora (Bazzite, Silverblue, Kinoite …): kernel parameters go through
    /// `rpm-ostree kargs`, not `grubby`.
    pub atomic: bool,
}

impl Distribution {
    pub fn parse(text: &str) -> Distribution {
        let value = |key: &str| {
            text.lines()
                .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
                .map(|value| value.trim().trim_matches(['"', '\'']).to_string())
                .filter(|value| !value.is_empty())
        };
        let id = value("ID")
            .unwrap_or_else(|| "linux".to_string())
            .to_lowercase();
        let like = value("ID_LIKE").unwrap_or_default().to_lowercase();
        let family = std::iter::once(id.as_str())
            .chain(like.split_whitespace())
            .find_map(|candidate| match candidate {
                "nixos" => Some(Family::Nixos),
                "arch" => Some(Family::Arch),
                "fedora" => Some(Family::Fedora),
                "debian" | "ubuntu" => Some(Family::Debian),
                _ => None,
            })
            .unwrap_or(Family::Other);
        let variant = value("VARIANT_ID").unwrap_or_default().to_lowercase();
        let atomic = family == Family::Fedora
            && (id == "bazzite"
                || variant.ends_with("-atomic")
                || ["silverblue", "kinoite", "sericea", "onyx"].contains(&variant.as_str()));
        let name = value("PRETTY_NAME")
            .or_else(|| value("NAME"))
            .unwrap_or_else(|| id.clone());
        Distribution {
            id,
            name,
            family,
            atomic,
        }
    }

    fn read(roots: &Roots) -> Distribution {
        let text = roots
            .os_release
            .iter()
            .find_map(|path| fs::read_to_string(path).ok())
            .unwrap_or_default();
        Distribution::parse(&text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// Something can be improved.
    Hint,
    /// Nothing to do.
    Fine,
    /// The machine lacks what the tip is about.
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Source {
    pub title: &'static str,
    pub url: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Remedy {
    /// What to do, in a sentence or two.
    pub text: String,
    /// The line to copy, when there is one: a command, or on NixOS a configuration line.
    pub copy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tip {
    pub id: &'static str,
    pub title: &'static str,
    /// One sentence on why it matters.
    pub why: &'static str,
    pub outcome: Outcome,
    /// What the check looked at and the value it found.
    pub found: String,
    /// Only for a hint.
    pub remedy: Option<Remedy>,
    pub sources: &'static [Source],
    /// The user hid this tip (`gamecore advice hide`).
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Advice {
    pub distribution: Distribution,
    /// In the order of the catalogue.
    pub tips: Vec<Tip>,
}

/// What every tip is, whatever the machine.
pub struct About {
    pub id: &'static str,
    pub title: &'static str,
    pub why: &'static str,
    pub sources: &'static [Source],
}

/// The result of one check.
struct Check {
    outcome: Outcome,
    found: String,
    remedy: Option<Remedy>,
}

impl Check {
    fn fine(found: impl Into<String>) -> Check {
        Check {
            outcome: Outcome::Fine,
            found: found.into(),
            remedy: None,
        }
    }

    fn not_applicable(found: impl Into<String>) -> Check {
        Check {
            outcome: Outcome::NotApplicable,
            found: found.into(),
            remedy: None,
        }
    }

    fn hint(found: impl Into<String>, remedy: Remedy) -> Check {
        Check {
            outcome: Outcome::Hint,
            found: found.into(),
            remedy: Some(remedy),
        }
    }
}

fn remedy(text: impl Into<String>, copy: Option<String>) -> Remedy {
    Remedy {
        text: text.into(),
        copy,
    }
}

pub const NTSYNC: About = About {
    id: "ntsync",
    title: "Fast synchronisation for Wine and Proton (ntsync)",
    why: "Wine 11 and Proton use the kernel's ntsync driver when /dev/ntsync is there, which \
          makes the synchronisation that Windows games do all the time faster; without it they \
          fall back to a slower way.",
    sources: &[
        Source {
            title: "Wine 11.0 release notes: Synchronization / Threading",
            url: "https://gitlab.winehq.org/wine/wine/-/releases/wine-11.0",
        },
        Source {
            title: "Linux kernel documentation: NT synchronization primitive driver",
            url: "https://docs.kernel.org/userspace-api/ntsync.html",
        },
        Source {
            title: "Proton README: runtime options (PROTON_NO_NTSYNC)",
            url: "https://github.com/ValveSoftware/Proton/blob/proton_11.0/README.md",
        },
    ],
};

pub const FD_LIMIT: About = About {
    id: "fd-limit",
    title: "File limit for esync",
    why: "Without ntsync, Wine builds with esync (wine-staging, Proton before 11.0) keep one \
          file descriptor per synchronisation object, and a game that needs more than the hard \
          limit allows fails with \"too many open files\".",
    sources: &[
        Source {
            title: "README.esync: the file descriptor limit",
            url: "https://github.com/zfigura/wine/blob/esync/README.esync",
        },
        Source {
            title: "systemd 240 NEWS: the default hard RLIMIT_NOFILE becomes 512K",
            url: "https://github.com/systemd/systemd/blob/main/NEWS",
        },
    ],
};

pub const MAX_MAP_COUNT: About = About {
    id: "max-map-count",
    title: "Memory map limit (vm.max_map_count)",
    why: "Some Windows games under Wine and Proton (DayZ, Hogwarts Legacy, Counter-Strike 2 \
          are named) map more memory areas than the kernel's old default of 65530 allows and \
          crash or do not start; Fedora, Arch and NixOS ship 1048576.",
    sources: &[
        Source {
            title: "Fedora change: Increase vm.max_map_count value",
            url: "https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount",
        },
        Source {
            title: "Arch Linux news: Increasing the default vm.max_map_count value",
            url: "https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/",
        },
    ],
};

pub const CPUFREQ_DRIVER: About = About {
    id: "cpufreq-driver",
    title: "Frequency driver amd-pstate",
    why: "On AMD processors the kernel documents amd-pstate as the faster and more efficient \
          frequency driver; acpi-cpufreq only knows the few fixed steps the ACPI tables offer, \
          usually three.",
    sources: &[Source {
        title: "Linux kernel documentation: amd-pstate CPU Performance Scaling Driver",
        url: "https://docs.kernel.org/admin-guide/pm/amd-pstate.html",
    }],
};

pub const NVIDIA_MODESET: About = About {
    id: "nvidia-modeset",
    title: "Kernel modesetting for the NVIDIA driver",
    why: "Without kernel modesetting (nvidia_drm modeset) the NVIDIA driver has no GBM backend, \
          so Wayland programs, and Xwayland's accelerated path for X11 games, cannot render on \
          the card.",
    sources: &[
        Source {
            title: "NVIDIA driver README: GBM and GBM-based Wayland compositors",
            url: "https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/gbm.html",
        },
        Source {
            title: "NVIDIA driver README: Direct Rendering Manager Kernel Modesetting",
            url: "https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/kms.html",
        },
    ],
};

pub const RESIZABLE_BAR: About = About {
    id: "resizable-bar",
    title: "Resizable BAR",
    why: "With a large BAR the processor reaches all of the graphics memory at once instead of \
          through a 256 MiB window, which NVIDIA reports to raise performance in certain games. \
          It is the same for every maker of graphics cards; AMD calls it Smart Access Memory.",
    sources: &[
        Source {
            title: "NVIDIA: GeForce RTX 30 Series performance accelerates with Resizable BAR",
            url: "https://www.nvidia.com/en-us/geforce/news/geforce-rtx-30-series-resizable-bar-support/",
        },
        Source {
            title: "Linux kernel ABI: sysfs-bus-pci, resourceN_resize",
            url: "https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-bus-pci",
        },
    ],
};

pub const COMPETITORS: About = About {
    id: "competitors",
    title: "Other tuning tools",
    why: "Two programs that switch the same settings undo each other's changes, and which \
          value is in effect then depends on who wrote last.",
    sources: &[
        Source {
            title: "falcond README: what a profile switches",
            url: "https://github.com/PikaOS-Linux/falcond",
        },
        Source {
            title: "auto-cpufreq README: conflicts with power-profiles-daemon",
            url: "https://github.com/AdnanHodzic/auto-cpufreq",
        },
    ],
};

pub const BACKGROUND_LOAD: About = About {
    id: "background-load",
    title: "Background load: btrfs balance",
    why: "A btrfs balance is very I/O and quite CPU intensive, which slows down a game that \
          loads from the same disks while it runs.",
    sources: &[Source {
        title: "btrfs documentation: Balance, performance implications",
        url: "https://btrfs.readthedocs.io/en/latest/Balance.html",
    }],
};

pub const BATTERY: About = About {
    id: "battery",
    title: "Performance profile on battery",
    why: "On battery the performance power profile empties the battery sooner and makes the \
          laptop warmer. Some setups switch to power-saver on battery by themselves (the \
          desktop, or power-profiles-daemon on some machines); while a game runs, GameCore's \
          profile is set over that.",
    sources: &[Source {
        title: "Linux kernel ABI: sysfs-class-power",
        url: "https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-class-power",
    }],
};

pub const ANANICY: About = About {
    id: "ananicy",
    title: "Turn ananicy-cpp off",
    why: "ananicy-cpp sets the nice value, scheduling class, I/O priority, cgroup and cores of \
          every process its rules name by program name, whenever such a process starts. Next to \
          GameCore that costs: GameCore leaves those settings of a game's process to it, so a \
          profile's value does not apply there; a sched_ext scheduler reads the nice value and \
          the class, so GameCore does not start one whose input the rules set; the rules match \
          names the kernel cuts to 15 characters and that wrappers and Wine change; and a \
          process that suddenly has nice 19 or I/O class idle is hard to trace back. Its use is \
          on a machine whose CPU is full all the time; for a game, GameCore's profiles say the \
          same per game.",
    sources: &[
        Source {
            title: "GameCore documentation: next to ananicy-cpp, why off is better",
            url: concat!(
                "https://github.com/dMopp/gamecore/blob/v",
                env!("CARGO_PKG_VERSION"),
                "/docs/ananicy.md"
            ),
        },
        Source {
            title: "ananicy-cpp README: rules, types and what they set",
            url: "https://gitlab.com/ananicy-cpp/ananicy-cpp#rules",
        },
        Source {
            title: "CachyOS wiki, sched-ext: ananicy-cpp & sched-ext",
            url: "https://wiki.cachyos.org/configuration/sched-ext/",
        },
    ],
};

pub const SCX_SERVICE: About = About {
    id: "scx-service",
    title: "One program for sched_ext schedulers",
    why: "The kernel runs one sched_ext scheduler at a time, and scx.service (which scxcli and \
          scxtui manage) and scx_loader each start one: next to each other, the one that starts \
          second fails. GameCore switches a scheduler per game only through scx_loader, and \
          never against scx.service.",
    sources: &[
        Source {
            title: "sched-ext/scx 1.1.5, scxcli: how it manages scx.service",
            url: "https://github.com/sched-ext/scx/blob/v1.1.5/tools/scxcli/README.md#how-it-works",
        },
        Source {
            title: "Linux, kernel/sched/ext/ext.c: a second scheduler is refused while one runs",
            url: "https://github.com/torvalds/linux/blob/693c2e04e3f1/kernel/sched/ext/ext.c#L8685-L8688",
        },
        Source {
            title: "GameCore documentation: sched_ext, what it needs",
            url: concat!(
                "https://github.com/dMopp/gamecore/blob/v",
                env!("CARGO_PKG_VERSION"),
                "/docs/sched-ext.md#what-it-needs"
            ),
        },
    ],
};

#[cfg(feature = "measure")]
pub const MEASURING: About = About {
    id: "measuring",
    title: "Frame times for measurements (MangoHud)",
    why: "'gamecore measure' compares two values of a setting by the frame times MangoHud \
          logs; without MangoHud there is nothing to compare.",
    sources: &[Source {
        title: "MangoHud README: installation and logging",
        url: "https://github.com/flightlessmango/MangoHud#readme",
    }],
};

#[cfg(feature = "measure")]
pub const MEASURED: About = About {
    id: "measured",
    title: "Results of your measurements (gamecore measure)",
    why: "A value that measured better for a game than the other one is worth keeping in \
          the game's profile; GameCore does not put it there by itself.",
    sources: &[Source {
        title: "GameCore documentation: measuring a setting",
        url: concat!(
            "https://github.com/dMopp/gamecore/blob/v",
            env!("CARGO_PKG_VERSION"),
            "/docs/measuring.md"
        ),
    }],
};

/// Every tip, in the order they are checked and listed.
pub const CATALOGUE: &[&About] = &[
    &NTSYNC,
    &FD_LIMIT,
    &MAX_MAP_COUNT,
    &CPUFREQ_DRIVER,
    &NVIDIA_MODESET,
    &RESIZABLE_BAR,
    &COMPETITORS,
    &ANANICY,
    &SCX_SERVICE,
    &BACKGROUND_LOAD,
    &BATTERY,
    #[cfg(feature = "measure")]
    &MEASURING,
    #[cfg(feature = "measure")]
    &MEASURED,
];

/// Look at the machine. `hidden` are the ids the user hid; they are checked all the same.
/// `performance`: the profiles that ask for the performance power profile, as `gamecore
/// check` names them ("[default]", "the built-in default", `game "wow.exe"`). `games`: the
/// keys of the game profiles, for the tip about ananicy-cpp.
pub fn check(
    roots: &Roots,
    user: &User,
    hidden: &BTreeSet<String>,
    performance: &[String],
    games: &[String],
) -> Advice {
    let distribution = Distribution::read(roots);
    let ntsync = ntsync(roots, &distribution);
    let ntsync_usable = ntsync.outcome == Outcome::Fine;
    let checks = [
        (&NTSYNC, ntsync),
        (&FD_LIMIT, fd_limit(user, ntsync_usable, &distribution)),
        (&MAX_MAP_COUNT, max_map_count(roots, &distribution)),
        (&CPUFREQ_DRIVER, cpufreq_driver(roots, &distribution)),
        (&NVIDIA_MODESET, nvidia_modeset(roots, user, &distribution)),
        (&RESIZABLE_BAR, resizable_bar(roots)),
        (&COMPETITORS, competitors(roots, &distribution)),
        (&ANANICY, ananicy(roots, games, &distribution)),
        (&SCX_SERVICE, scx_service(roots, &distribution)),
        (&BACKGROUND_LOAD, background_load(roots)),
        (&BATTERY, battery(roots, performance)),
        #[cfg(feature = "measure")]
        (&MEASURING, measuring(user, &distribution)),
        #[cfg(feature = "measure")]
        (&MEASURED, measured(user, &distribution)),
    ];
    let tips = checks
        .into_iter()
        .map(|(about, check)| Tip {
            id: about.id,
            title: about.title,
            why: about.why,
            outcome: check.outcome,
            found: check.found,
            remedy: check.remedy,
            sources: about.sources,
            hidden: hidden.contains(about.id),
        })
        .collect();
    Advice { distribution, tips }
}

/// A laptop on battery with a profile that asks for the performance power profile.
fn battery(roots: &Roots, performance: &[String]) -> Check {
    let Some(power) = crate::hardware::power_supply(&roots.sys) else {
        return Check::not_applicable("this machine has no battery");
    };
    let found = power.describe();
    if !power.on_battery {
        return Check::fine(found);
    }
    if performance.is_empty() {
        return Check::fine(format!(
            "{found}; no profile asks for the performance power profile"
        ));
    }
    let mut who = performance
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if performance.len() > 3 {
        who.push_str(&format!(" and {} more", performance.len() - 3));
    }
    Check::hint(
        format!("{found}, and power_profile = \"performance\" is set by {who}"),
        remedy(
            "For games played on battery, set power_profile = \"balanced\" (or \"keep\", to \
             leave the profile to the desktop) in [default] or in their profiles; on mains the \
             performance profile is fine.",
            Some("power_profile = \"balanced\"".to_string()),
        ),
    )
}

#[cfg(feature = "measure")]
fn measuring(user: &User, distribution: &Distribution) -> Check {
    if let Some(steam) = &user.flatpak_steam {
        let native = match &user.mangohud {
            Some(found) => format!("MangoHud is installed ({found}); "),
            None => String::new(),
        };
        return match &steam.extension {
            Some(extension) => Check::fine(format!(
                "{native}Steam is installed as a Flatpak, and MangoHud's Flatpak extension \
                 with it ({})",
                extension.display()
            )),
            None => Check::hint(
                format!(
                    "{native}Steam is installed as a Flatpak, but MangoHud's Flatpak extension \
                     ({}) is not, which games in Flatpak Steam need",
                    crate::measure::flatpak::EXTENSION
                ),
                remedy(
                    "Install the extension; then turn it on with MANGOHUD=1 %command% in a \
                     game's launch options:",
                    Some(steam.install_extension()),
                ),
            ),
        };
    }
    if let Some(found) = &user.mangohud {
        return Check::fine(format!("MangoHud is installed ({found})"));
    }
    let found = "neither the mangohud program nor its Vulkan layer was found";
    let install = match distribution.family {
        Family::Nixos => remedy(
            "Add MangoHud to your configuration and rebuild:",
            Some("environment.systemPackages = [ pkgs.mangohud ];".to_string()),
        ),
        Family::Arch => remedy(
            "Install MangoHud (lib32-mangohud too for 32-bit games):",
            Some("sudo pacman -S mangohud lib32-mangohud".to_string()),
        ),
        Family::Fedora if distribution.atomic => remedy(
            "Install MangoHud into the image and reboot:",
            Some("rpm-ostree install mangohud".to_string()),
        ),
        Family::Fedora => remedy(
            "Install MangoHud:",
            Some("sudo dnf install mangohud".to_string()),
        ),
        Family::Debian => remedy(
            "Install MangoHud:",
            Some("sudo apt install mangohud".to_string()),
        ),
        Family::Other => remedy(
            "Install MangoHud from your distribution's packages, or as its README describes.",
            None,
        ),
    };
    Check::hint(found, install)
}

#[cfg(feature = "measure")]
/// What a value is in the words of the configuration, per game: TOML, or on NixOS the
/// option of the module.
fn profile_lines(
    game: &str,
    settings: &serde_json::Value,
    distribution: &Distribution,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, value) in settings.as_object().into_iter().flatten() {
        let entries: Vec<(String, &serde_json::Value)> = match value {
            serde_json::Value::Object(table) => table
                .iter()
                .map(|(name, value)| (format!("{key}.\"{name}\""), value))
                .collect(),
            other => vec![(key.clone(), other)],
        };
        for (path, value) in entries {
            lines.push(match distribution.family {
                Family::Nixos => {
                    format!("services.gamecore.settings.games.\"{game}\".{path} = {value};")
                }
                _ => format!("{path} = {value}"),
            });
        }
    }
    lines
}

#[cfg(feature = "measure")]
/// Does the effective profile have these settings already?
fn has_already(effective: &serde_json::Value, settings: &serde_json::Value) -> bool {
    settings
        .as_object()
        .into_iter()
        .flatten()
        .all(|(key, value)| match value {
            serde_json::Value::Object(table) => table
                .iter()
                .all(|(name, value)| effective[key][name] == *value),
            other => effective[key] == *other,
        })
}

#[cfg(feature = "measure")]
fn measured(user: &User, distribution: &Distribution) -> Check {
    let records = match &user.measurements {
        Ok(records) => records,
        Err(error) => return Check::not_applicable(format!("the results cannot be read: {error}")),
    };
    let latest = measure::latest(records);
    if latest.is_empty() {
        return Check::not_applicable("no measurement yet ('gamecore measure')");
    }
    let mut better = Vec::new();
    let mut said = Vec::new();
    let mut copy = Vec::new();
    for record in latest {
        let day = crate::day(record.when);
        let Some(side) = record.winner() else {
            said.push(format!(
                "{}, {} ({day}): {}",
                record.name, record.setting, record.summary
            ));
            continue;
        };
        let (winner, loser) = match side {
            measure::Side::A => (&record.a, &record.b),
            measure::Side::B => (&record.b, &record.a),
        };
        let change = record.decisive().map_or(0.0, |c| c.change.abs());
        let line = format!(
            "for {} {} = {} measured better than {} ({change:.1} % shorter mean frame time, \
             more than the noise, {day})",
            record.name, record.setting, winner.label, loser.label
        );
        match user.effective.get(&record.game) {
            Some(effective) if has_already(effective, &winner.settings) => {
                said.push(format!("{line}; its profile has it"));
            }
            _ => {
                better.push(line);
                if distribution.family != Family::Nixos {
                    copy.push(format!("[games.\"{}\"]", record.game));
                }
                copy.extend(profile_lines(&record.game, &winner.settings, distribution));
            }
        }
    }
    if better.is_empty() {
        return Check::fine(said.join("; "));
    }
    let text = match distribution.family {
        Family::Nixos => {
            "Set the value that measured better in the game's profile in your \
                          configuration (or in the window) and rebuild. A measurement holds \
                          for the game, the scene and the machine it was made with."
        }
        _ => {
            "Set the value that measured better in the game's profile, in the window or in \
              the configuration. A measurement holds for the game, the scene and the machine \
              it was made with."
        }
    };
    let mut found = better.join("; ");
    if !said.is_empty() {
        found.push_str(&format!("; {}", said.join("; ")));
    }
    Check::hint(found, remedy(text, Some(copy.join("\n"))))
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// `6.17.9-2-cachyos` → (6, 17).
fn kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut parts = release.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// The words of the kernel command line.
fn cmdline(roots: &Roots) -> Vec<String> {
    read_trimmed(&roots.proc.join("cmdline"))
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// How to add a kernel parameter on this distribution.
fn kernel_parameter(distribution: &Distribution, parameter: &str) -> Remedy {
    match distribution.family {
        Family::Nixos => remedy(
            "Add the kernel parameter to boot.kernelParams in your configuration, rebuild and \
             reboot:",
            Some(format!("boot.kernelParams = [ \"{parameter}\" ];")),
        ),
        Family::Fedora if distribution.atomic => remedy(
            "Add the kernel parameter and reboot:",
            Some(format!("rpm-ostree kargs --append={parameter}")),
        ),
        Family::Fedora => remedy(
            "Add the kernel parameter to every installed kernel and reboot:",
            Some(format!(
                "sudo grubby --update-kernel=ALL --args=\"{parameter}\""
            )),
        ),
        family => {
            let update = if family == Family::Debian {
                "sudo update-grub"
            } else {
                "sudo grub-mkconfig -o /boot/grub/grub.cfg"
            };
            remedy(
                format!(
                    "Add {parameter} to the kernel command line of your boot loader and \
                     reboot. With GRUB: add it to GRUB_CMDLINE_LINUX_DEFAULT in \
                     /etc/default/grub, then run {update}."
                ),
                None,
            )
        }
    }
}

/// Wine uses the driver from this kernel on (Wine 11.0 release notes).
const NTSYNC_KERNEL: (u32, u32) = (6, 14);

fn ntsync(roots: &Roots, distribution: &Distribution) -> Check {
    let release = read_trimmed(&roots.proc.join("sys/kernel/osrelease"));
    let kernel = release.as_deref().unwrap_or("of unknown version");
    let device = roots.dev.join("ntsync");
    // Opening the device only creates an ntsync instance, which closing it ends again.
    match fs::OpenOptions::new().read(true).write(true).open(&device) {
        Ok(_) => {
            return Check::fine(format!(
                "/dev/ntsync can be opened by this user (kernel {kernel})"
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            let fix = match distribution.family {
                Family::Nixos => remedy(
                    "The kernel creates /dev/ntsync usable by everyone; a udev rule in your \
                     configuration narrows that. Remove it, or open the device up again:",
                    Some(
                        "services.udev.extraRules = ''KERNEL==\"ntsync\", MODE=\"0666\"'';"
                            .to_string(),
                    ),
                ),
                _ => remedy(
                    "The kernel creates /dev/ntsync usable by everyone; a udev rule on this \
                     system narrows that. Find it with grep ntsync /etc/udev/rules.d/* \
                     /usr/lib/udev/rules.d/* and remove it, or open the device up again:",
                    Some(
                        "echo 'KERNEL==\"ntsync\", MODE=\"0666\"' | sudo tee \
                         /etc/udev/rules.d/99-ntsync.rules && sudo udevadm control --reload \
                         && sudo udevadm trigger --name-match=ntsync"
                            .to_string(),
                    ),
                ),
            };
            return Check::hint(
                format!("/dev/ntsync is there, but this user cannot open it: {error}"),
                fix,
            );
        }
    }
    match release.as_deref().and_then(kernel_version) {
        Some(version) if version < NTSYNC_KERNEL => Check::not_applicable(format!(
            "kernel {kernel} is older than 6.14, the first whose ntsync driver Wine uses"
        )),
        None => Check::not_applicable("/dev/ntsync is missing and the kernel version is unknown"),
        Some(_) => Check::hint(
            format!("/dev/ntsync is missing: the ntsync module of kernel {kernel} is not loaded"),
            match distribution.family {
                Family::Nixos => remedy(
                    "Load the module at boot: add it to boot.kernelModules in your \
                     configuration and rebuild.",
                    Some("boot.kernelModules = [ \"ntsync\" ];".to_string()),
                ),
                _ => remedy(
                    "Load the module now and at every boot. If modprobe finds no module, the \
                     kernel was built without CONFIG_NTSYNC and another kernel is needed.",
                    Some(
                        "echo ntsync | sudo tee /etc/modules-load.d/ntsync.conf && sudo \
                         modprobe ntsync"
                            .to_string(),
                    ),
                ),
            },
        ),
    }
}

/// What systemd has given every program since version 240, and plenty for esync.
const NOFILE_ENOUGH: u64 = 524288;

fn fd_limit(user: &User, ntsync_usable: bool, distribution: &Distribution) -> Check {
    if ntsync_usable {
        return Check::not_applicable(
            "ntsync is usable, so Wine and Proton do not need esync's file descriptors",
        );
    }
    let Some(limit) = user.nofile_hard else {
        return Check::not_applicable("the file limit of this user could not be read");
    };
    let shown = if limit == u64::MAX {
        "unlimited".to_string()
    } else {
        limit.to_string()
    };
    if limit >= NOFILE_ENOUGH {
        return Check::fine(format!("the hard limit for open files is {shown}"));
    }
    let fix = match distribution.family {
        Family::Nixos => remedy(
            "Raise the hard limit systemd gives every program (NixOS 25.11 and later), \
             rebuild and log in again:",
            Some(
                "systemd.settings.Manager.DefaultLimitNOFILE = \"1024:524288\";\n\
                 systemd.user.settings.Manager.DefaultLimitNOFILE = \"1024:524288\";"
                    .to_string(),
            ),
        ),
        _ => remedy(
            "Raise the hard limit systemd gives every program, then log in again. Without \
             systemd: a line '* hard nofile 524288' in /etc/security/limits.conf.",
            Some(
                "sudo mkdir -p /etc/systemd/system.conf.d /etc/systemd/user.conf.d && printf \
                 '[Manager]\\nDefaultLimitNOFILE=1024:524288\\n' | sudo tee \
                 /etc/systemd/system.conf.d/90-nofile.conf \
                 /etc/systemd/user.conf.d/90-nofile.conf && sudo systemctl daemon-reexec"
                    .to_string(),
            ),
        ),
    };
    Check::hint(
        format!("the hard limit for open files is {shown}, below {NOFILE_ENOUGH}, and ntsync is not usable"),
        fix,
    )
}

/// What Fedora, Arch and NixOS ship.
const MAP_COUNT: u64 = 1048576;

fn max_map_count(roots: &Roots, distribution: &Distribution) -> Check {
    let Some(count) = read_trimmed(&roots.proc.join("sys/vm/max_map_count"))
        .and_then(|text| text.parse::<u64>().ok())
    else {
        return Check::not_applicable("vm.max_map_count could not be read");
    };
    if count >= MAP_COUNT {
        return Check::fine(format!("vm.max_map_count is {count}"));
    }
    let fix = match distribution.family {
        Family::Nixos => remedy(
            "NixOS sets 1048576 unless the configuration lowers it. Set it in your \
             configuration and rebuild:",
            Some(format!(
                "boot.kernel.sysctl.\"vm.max_map_count\" = {MAP_COUNT};"
            )),
        ),
        family => {
            let shipped = match family {
                Family::Fedora => {
                    "Fedora ships 1048576 since version 39, so a file in \
                                   /etc/sysctl.d probably lowers it; remove that line, or set \
                                   it again:"
                }
                Family::Arch => {
                    "Arch ships 1048576 since filesystem 2024.04.07, so a file in \
                                 /etc/sysctl.d probably lowers it; remove that line, or set it \
                                 again:"
                }
                _ => "Set it now and at every boot:",
            };
            remedy(
                shipped,
                Some(format!(
                    "echo 'vm.max_map_count = {MAP_COUNT}' | sudo tee \
                     /etc/sysctl.d/99-max-map-count.conf && sudo sysctl --system"
                )),
            )
        }
    };
    Check::hint(
        format!("vm.max_map_count is {count}, below {MAP_COUNT}"),
        fix,
    )
}

fn cpufreq_driver(roots: &Roots, distribution: &Distribution) -> Check {
    let vendor = fs::read_to_string(roots.proc.join("cpuinfo"))
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == "vendor_id").then(|| value.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let cpu = roots.sys.join("devices/system/cpu");
    let driver = read_trimmed(&cpu.join("cpu0/cpufreq/scaling_driver"))
        .or_else(|| read_trimmed(&cpu.join("cpufreq/policy0/scaling_driver")));
    if vendor != "AuthenticAMD" {
        // Intel's own driver is the counterpart of amd-pstate; say so, as "powersave" as its
        // governor looks wrong to many
        return Check::not_applicable(match driver.as_deref() {
            Some(driver @ ("intel_pstate" | "intel_cpufreq")) if vendor == "GenuineIntel" => {
                format!(
                    "not an AMD processor ({vendor}); the frequency driver is {driver}, Intel's \
                     own, which is what this processor should use"
                )
            }
            _ => format!("not an AMD processor ({vendor})"),
        });
    }
    let Some(driver) = driver else {
        return Check::not_applicable("no CPU frequency driver is in use");
    };
    if driver.starts_with("amd-pstate") {
        return Check::fine(format!("the frequency driver is {driver}"));
    }
    // cppc_acpi lists the firmware's CPPC values here; amd-pstate needs them (`_CPC`)
    if !cpu.join("cpu0/acpi_cppc").is_dir() {
        return Check::not_applicable(format!(
            "the frequency driver is {driver}; the firmware offers no CPPC, which amd-pstate \
             needs"
        ));
    }
    let disabled = cmdline(roots)
        .iter()
        .any(|word| word == "amd_pstate=disable");
    let mut found = format!("the frequency driver is {driver} although the firmware offers CPPC");
    let mut fix = kernel_parameter(distribution, "amd_pstate=active");
    if disabled {
        found.push_str("; the kernel command line has amd_pstate=disable");
        fix.text = format!(
            "Remove amd_pstate=disable from the kernel command line. {}",
            fix.text
        );
    }
    Check::hint(found, fix)
}

fn nvidia_modeset(roots: &Roots, user: &User, distribution: &Distribution) -> Check {
    let Some(modeset) = read_trimmed(&roots.sys.join("module/nvidia_drm/parameters/modeset"))
    else {
        return Check::not_applicable("the NVIDIA driver's nvidia_drm module is not loaded");
    };
    if modeset == "Y" {
        return Check::fine("nvidia_drm modeset is Y");
    }
    if !user.wayland {
        return Check::not_applicable(format!(
            "nvidia_drm modeset is {modeset}, which matters only in a Wayland session, and \
             this is none"
        ));
    }
    let switched_off = cmdline(roots)
        .into_iter()
        .find(|word| word == "nvidia_drm.modeset=0" || word == "nvidia-drm.modeset=0");
    let mut found = format!("nvidia_drm modeset is {modeset} in a Wayland session");
    let mut fix = match distribution.family {
        Family::Nixos => remedy(
            "Switch kernel modesetting on in your configuration and rebuild:",
            Some("hardware.nvidia.modesetting.enable = true;".to_string()),
        ),
        Family::Fedora => kernel_parameter(distribution, "nvidia-drm.modeset=1"),
        family => {
            let initramfs = match family {
                Family::Arch => "sudo mkinitcpio -P",
                Family::Debian => "sudo update-initramfs -u",
                _ => "your distribution's tool",
            };
            remedy(
                format!(
                    "Current NVIDIA drivers switch it on by default, so something switches it off: \
                     look for modeset=0 in /etc/modprobe.d/ and remove it. Or switch it on \
                     explicitly, rebuild the initramfs if the NVIDIA modules are in it \
                     ({initramfs}) and reboot:"
                ),
                Some(
                    "echo 'options nvidia_drm modeset=1' | sudo tee \
                     /etc/modprobe.d/nvidia-drm-modeset.conf"
                        .to_string(),
                ),
            )
        }
    };
    if let Some(word) = switched_off {
        found.push_str(&format!("; the kernel command line has {word}"));
        fix.text = format!("Remove {word} from the kernel command line. {}", fix.text);
    }
    Check::hint(found, fix)
}

/// The window a BAR traditionally gives on the graphics memory.
const SMALL_BAR: u64 = 256 << 20;

fn resizable_bar(roots: &Roots) -> Check {
    struct Card {
        slot: String,
        vendor: &'static str,
        bar: u32,
        current: u64,
        largest: u64,
    }
    let devices = roots.sys.join("bus/pci/devices");
    let mut slots: Vec<PathBuf> = fs::read_dir(&devices)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    slots.sort();
    let mut cards = Vec::new();
    for device in slots {
        // PCI class 0x03: display controllers
        if !read_trimmed(&device.join("class")).is_some_and(|class| class.starts_with("0x03")) {
            continue;
        }
        let ranges: Vec<u64> = fs::read_to_string(device.join("resource"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut fields = line.split_whitespace().map(|field| {
                    u64::from_str_radix(field.trim_start_matches("0x"), 16).unwrap_or(0)
                });
                let (start, end) = (fields.next().unwrap_or(0), fields.next().unwrap_or(0));
                if end > start {
                    end - start + 1
                } else {
                    0
                }
            })
            .collect();
        // resourceN_resize: a bitmap of the sizes BAR N can have, bit 0 = 1 MiB
        let resizable = fs::read_dir(&device)
            .map(|entries| entries.flatten().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let bar: u32 = name
                    .strip_prefix("resource")?
                    .strip_suffix("_resize")?
                    .parse()
                    .ok()?;
                let bits =
                    u64::from_str_radix(read_trimmed(&entry.path())?.trim_start_matches("0x"), 16)
                        .ok()?;
                let highest = bits.checked_ilog2()?;
                Some((bar, 1u64.checked_shl(highest + 20)?))
            })
            .max_by_key(|(_, largest)| *largest);
        let Some((bar, largest)) = resizable else {
            continue;
        };
        let vendor = match read_trimmed(&device.join("vendor")).as_deref() {
            Some("0x10de") => "NVIDIA",
            Some("0x1002") => "AMD",
            Some("0x8086") => "Intel",
            _ => "graphics card",
        };
        cards.push(Card {
            slot: device
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            vendor,
            bar,
            current: ranges.get(bar as usize).copied().unwrap_or(0),
            largest,
        });
    }
    if cards.is_empty() {
        return Check::not_applicable(
            "no graphics card here can resize its BAR (no resourceN_resize in \
             /sys/bus/pci/devices)",
        );
    }
    let describe = |card: &Card| {
        format!(
            "{} ({}): BAR {} is {}, the card supports up to {}",
            card.slot,
            card.vendor,
            card.bar,
            size(card.current),
            size(card.largest)
        )
    };
    let small: Vec<&Card> = cards
        .iter()
        .filter(|card| card.current <= SMALL_BAR && card.largest > card.current)
        .collect();
    if small.is_empty() {
        return Check::fine(cards.iter().map(describe).collect::<Vec<_>>().join("; "));
    }
    Check::hint(
        small
            .into_iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join("; "),
        remedy(
            "Switch on \"Above 4G Decoding\" and \"Re-Size BAR Support\" (on AMD boards also \
             called Smart Access Memory) in the firmware setup, with CSM off, and reboot. A \
             firmware update of the mainboard or the card may be needed first. There is no \
             command for this.",
            None,
        ),
    )
}

/// Tuning tools that switch what GameCore switches, by program name.
const COMPETING: [&str; 2] = ["falcond", "auto-cpufreq"];

fn competitors(roots: &Roots, distribution: &Distribution) -> Check {
    let procs = crate::scanner::read_procs(&roots.proc, 0);
    let running: Vec<(&str, u32)> = COMPETING
        .iter()
        .filter_map(|tool| {
            procs
                .iter()
                .find(|proc| program_names(&proc.argv).iter().any(|name| name == tool))
                .map(|proc| (*tool, proc.pid))
        })
        .collect();
    if running.is_empty() {
        return Check::fine("neither falcond nor auto-cpufreq is running");
    }
    let nixos = distribution.family == Family::Nixos;
    let has = |tool: &str| running.iter().any(|(name, _)| *name == tool);
    let mut texts = Vec::new();
    let mut copies = Vec::new();
    if has("falcond") {
        texts.push(
            "falcond switches the X3D cache mode, split-lock mitigation and a performance mode \
             per game, as GameCore does: use one of the two, or leave those settings out of \
             GameCore's profiles."
                .to_string(),
        );
        if nixos {
            texts.push("To stop falcond, remove it from your configuration.".to_string());
        } else {
            copies.push("sudo systemctl disable --now falcond".to_string());
        }
    }
    if has("auto-cpufreq") {
        texts.push(
            "auto-cpufreq switches power-profiles-daemon off, through which GameCore changes \
             the power profile."
                .to_string(),
        );
        if nixos {
            copies.push("services.auto-cpufreq.enable = false;".to_string());
        } else {
            texts.push(
                "After stopping it, switch power-profiles-daemon back on: sudo systemctl unmask \
                 power-profiles-daemon, then sudo systemctl enable --now power-profiles-daemon \
                 (on Fedora 41 and later the service is tuned-ppd)."
                    .to_string(),
            );
            copies.push("sudo systemctl disable --now auto-cpufreq".to_string());
        }
    }
    if !copies.is_empty() {
        texts.push(if nixos {
            "To stop auto-cpufreq, set in your configuration:".to_string()
        } else {
            let tools: Vec<&str> = running.iter().map(|(tool, _)| *tool).collect();
            format!("To stop {}:", tools.join(" and "))
        });
    }
    Check::hint(
        running
            .iter()
            .map(|(tool, pid)| format!("{tool} is running (pid {pid})"))
            .collect::<Vec<_>>()
            .join("; "),
        remedy(
            texts.join(" "),
            (!copies.is_empty()).then(|| copies.join("\n")),
        ),
    )
}

/// A running ananicy-cpp, and for how many game profiles of the configuration its rules set
/// what GameCore would set too. A hint, no fault: both work side by side.
fn ananicy(roots: &Roots, games: &[String], distribution: &Distribution) -> Check {
    let etc = roots
        .proc
        .parent()
        .map_or_else(|| PathBuf::from("/etc"), |root| root.join("etc"));
    let Some(ananicy) = crate::ananicy::find(&roots.proc, &etc) else {
        return Check::not_applicable("ananicy-cpp is not running");
    };
    let mut found = format!(
        "{} is running (pid {}, {} in {})",
        ananicy.program,
        ananicy.pid,
        crate::ananicy::rules_text(ananicy.rules.len()),
        ananicy.dir.display()
    );
    if !ananicy.sets.is_empty() {
        let keys: Vec<&str> = ananicy.sets.keys().map(String::as_str).collect();
        found.push_str(&format!("; its rules set {}", keys.join(", ")));
    }
    let ruled: Vec<String> = games
        .iter()
        .filter(|key| !crate::config::is_appid(key))
        .filter_map(|key| {
            let rule = ananicy.rules.named([key.as_str()]).into_iter().next()?;
            let held = ananicy.held(&rule.name);
            (!held.is_empty()).then(|| {
                let names: Vec<&str> = held.keys().map(String::as_str).collect();
                format!("{} ({})", rule.name, names.join(", "))
            })
        })
        .collect();
    if !ruled.is_empty() {
        let count = match ruled.len() {
            1 => "1 game".to_string(),
            n => format!("{n} games"),
        };
        found.push_str(&format!(
            "; for {count} it sets priorities, GameCore leaves those alone: {}",
            ruled.join(", ")
        ));
    }
    // what a sched_ext scheduler reads: GameCore starts none that reads it
    if ["nice", "sched", "cpuset"]
        .iter()
        .any(|key| ananicy.sets.contains_key(*key))
    {
        found.push_str("; GameCore starts no sched_ext scheduler that reads what they set");
    }
    let nixos = distribution.family == Family::Nixos;
    Check::hint(
        found,
        remedy(
            format!(
                "Turn it off, and GameCore's profiles apply as written, sched_ext schedulers \
                 included (docs/ananicy.md says why, with the sources). To keep it, GameCore \
                 goes on leaving to it what its rules set for a game's process; a rule can be \
                 removed, or overridden with a file of your own that sorts after it \
                 ({}/99-gamecore.rules with {{\"name\": \"…\"}} and none of these keys; \
                 ananicy-cpp reads its rules when it starts).",
                ananicy.dir.display()
            ),
            Some(if nixos {
                "services.ananicy.enable = false;".to_string()
            } else {
                format!("sudo systemctl disable --now {}", ananicy.program)
            }),
        ),
    )
}

/// scx.service runs a scheduler (a process in its control group), and scx_loader runs as
/// well: two programs that start sched_ext schedulers. A hint only for both; scx.service on its
/// own is a choice, and `gamecore hardware` says what it means for `scx_scheduler`.
fn scx_service(roots: &Roots, distribution: &Distribution) -> Check {
    let procs = crate::scanner::read_procs(&roots.proc, 0);
    let unit_of = |pid: u32| {
        // `0::/system.slice/scx.service`: the unified hierarchy
        let text = fs::read_to_string(roots.proc.join(pid.to_string()).join("cgroup")).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("0::"))
            .and_then(|path| path.rsplit('/').next())
            .map(str::to_string)
    };
    let Some(service) = procs
        .iter()
        .find(|proc| unit_of(proc.pid).as_deref() == Some(crate::knobs::SCX_SERVICE))
    else {
        return Check::not_applicable("scx.service runs no scheduler");
    };
    let program = program_names(&service.argv)
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut found = format!("scx.service runs {program} (pid {})", service.pid);
    let loader = procs.iter().find(|proc| {
        program_names(&proc.argv)
            .iter()
            .any(|name| name == "scx_loader")
    });
    let Some(loader) = loader else {
        found.push_str(
            "; scx_loader is not running. GameCore leaves the scheduler to scx.service: \
             scx_scheduler in a profile is not applied while it runs",
        );
        return Check::fine(found);
    };
    found.push_str(&format!(", and scx_loader runs too (pid {})", loader.pid));
    let nixos = distribution.family == Family::Nixos;
    Check::hint(
        found,
        remedy(
            format!(
                "Use one of the two. To let GameCore switch a scheduler per game through \
                 scx_loader, stop and disable scx.service{}. To keep scx.service, stop \
                 scx_loader and leave scx_scheduler out of GameCore's profiles. GameCore never \
                 switches against scx.service, and never starts, stops or changes it.",
                if nixos {
                    " (remove it from your configuration)"
                } else {
                    ": scxcli start default does both (without scxcli: sudo systemctl disable \
                     --now scx.service)"
                }
            ),
            (!nixos).then(|| "sudo scxcli start default".to_string()),
        ),
    )
}

fn background_load(roots: &Roots) -> Check {
    let btrfs = roots.sys.join("fs/btrfs");
    let mut filesystems: Vec<PathBuf> = fs::read_dir(&btrfs)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    filesystems.retain(|dir| dir.join("exclusive_operation").is_file());
    filesystems.sort();
    if filesystems.is_empty() {
        return Check::not_applicable("no btrfs file system is mounted");
    }
    let balancing: Vec<(String, Option<String>)> = filesystems
        .iter()
        .filter(|dir| read_trimmed(&dir.join("exclusive_operation")).as_deref() == Some("balance"))
        .map(|dir| {
            let uuid = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (uuid, mount_point(roots, dir))
        })
        .collect();
    let Some((uuid, mount)) = balancing.first() else {
        return Check::fine(format!(
            "no btrfs balance is running right now ({} btrfs file system(s))",
            filesystems.len()
        ));
    };
    let found = balancing
        .iter()
        .map(|(uuid, mount)| match mount {
            Some(mount) => {
                format!("a btrfs balance is running right now on {uuid}, mounted on {mount}")
            }
            None => format!("a btrfs balance is running right now on {uuid}"),
        })
        .collect::<Vec<_>>()
        .join("; ");
    let fix = match mount {
        Some(mount) => remedy(
            format!(
                "Let it finish before playing, or pause it while you play and resume it later \
                 with sudo btrfs balance resume {mount}:"
            ),
            Some(format!("sudo btrfs balance pause {mount}")),
        ),
        None => remedy(
            format!(
                "Let it finish before playing, or pause it while you play: sudo btrfs balance \
                 pause with the mount point of {uuid}, later sudo btrfs balance resume."
            ),
            None,
        ),
    };
    Check::hint(found, fix)
}

/// Where a btrfs file system (`/sys/fs/btrfs/<uuid>`) is mounted, the shortest path if it is
/// mounted more than once: its devices, matched against the sources in `/proc/self/mountinfo`.
fn mount_point(roots: &Roots, filesystem: &Path) -> Option<String> {
    let mut sources = BTreeSet::new();
    for entry in fs::read_dir(filesystem.join("devices")).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(mapped) = read_trimmed(&entry.path().join("dm/name")) {
            sources.insert(format!("/dev/mapper/{mapped}"));
        }
        sources.insert(format!("/dev/{name}"));
    }
    let mountinfo = fs::read_to_string(roots.proc.join("self/mountinfo")).ok()?;
    mountinfo
        .lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let mut right = right.split_whitespace();
            let (kind, source) = (right.next()?, right.next()?);
            let mount = left.split_whitespace().nth(4)?;
            (kind == "btrfs" && sources.contains(source)).then(|| mount.replace("\\040", " "))
        })
        .min_by_key(|mount| mount.len())
}

/// The names a process may be known by: its program, and for a script started through an
/// interpreter the script. A wrapper's name (`.falcond-wrapped`) counts as the program's.
fn program_names(argv: &[String]) -> Vec<String> {
    let clean = |arg: &str| {
        let base = arg.rsplit('/').next().unwrap_or(arg);
        base.trim_start_matches('.')
            .trim_end_matches("-wrapped")
            .to_string()
    };
    let Some(first) = argv.first() else {
        return Vec::new();
    };
    let program = clean(first);
    let mut names = vec![program.clone()];
    if program.starts_with("python") {
        if let Some(script) = argv.get(1).filter(|arg| !arg.starts_with('-')) {
            names.push(clean(script));
        }
    }
    names
}

/// `256 MiB`, `32 GiB`.
fn size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else {
        format!("{} MiB", bytes / MIB)
    }
}

impl Advice {
    /// The hints the user did not hide: what `gamecore status` and the overview count.
    pub fn hints(&self) -> usize {
        self.tips
            .iter()
            .filter(|tip| tip.outcome == Outcome::Hint && !tip.hidden)
            .count()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// What `gamecore advice` prints: the hints in full, the rest one line each. `all` also
    /// shows hidden hints in full.
    pub fn describe(&self, all: bool) -> String {
        let shown = |tip: &&Tip| tip.outcome == Outcome::Hint && (all || !tip.hidden);
        let hints: Vec<&Tip> = self.tips.iter().filter(shown).collect();
        let mut out = format!(
            "Remedies for: {} ({} family)\n\n",
            self.distribution.name,
            match self.distribution.family {
                Family::Nixos => "NixOS",
                Family::Arch => "Arch",
                Family::Fedora => "Fedora",
                Family::Debian => "Debian",
                Family::Other => "no known",
            }
        );
        match hints.len() {
            0 => out.push_str("No hints: nothing to improve that GameCore knows of.\n"),
            1 => out.push_str("1 hint:\n"),
            count => out.push_str(&format!("{count} hints:\n")),
        }
        for tip in &hints {
            let hidden = if tip.hidden { " (hidden)" } else { "" };
            out.push_str(&format!("\n{} – {}{hidden}\n", tip.id, tip.title));
            out.push_str(&crate::wrap(&tip.found, "  found:   ", "           "));
            out.push_str(&crate::wrap(tip.why, "  why:     ", "           "));
            if let Some(remedy) = &tip.remedy {
                out.push_str(&crate::wrap(&remedy.text, "  to do:   ", "           "));
                for line in remedy.copy.iter().flat_map(|copy| copy.lines()) {
                    out.push_str(&format!("             {line}\n"));
                }
            }
            for (index, source) in tip.sources.iter().enumerate() {
                let label = if index == 0 {
                    "  source:  "
                } else {
                    "           "
                };
                out.push_str(&format!("{label}{} – {}\n", source.title, source.url));
            }
        }
        let rest = |outcome: Outcome| -> Vec<&Tip> {
            self.tips
                .iter()
                .filter(|tip| tip.outcome == outcome)
                .collect()
        };
        for (heading, tips) in [
            ("Fine", rest(Outcome::Fine)),
            ("Not applicable", rest(Outcome::NotApplicable)),
        ] {
            if tips.is_empty() {
                continue;
            }
            out.push_str(&format!("\n{heading}:\n"));
            for tip in tips {
                out.push_str(&crate::wrap(
                    &tip.found,
                    &format!("  {:<16} ", tip.id),
                    &" ".repeat(19),
                ));
            }
        }
        let hidden: Vec<&str> = self
            .tips
            .iter()
            .filter(|tip| tip.outcome == Outcome::Hint && tip.hidden && !all)
            .map(|tip| tip.id)
            .collect();
        if !hidden.is_empty() {
            out.push_str(&format!(
                "\nHidden: {} ('gamecore advice --all' shows them, 'gamecore advice unhide ID' \
                 brings one back)\n",
                hidden.join(", ")
            ));
        }
        out
    }
}

/// The tips the user hid, by id, in `$XDG_CONFIG_HOME/gamecore/advice.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HiddenFile {
    #[serde(default)]
    hidden: BTreeSet<String>,
}

/// `$XDG_CONFIG_HOME/gamecore/advice.toml`, else `~/.config/gamecore/advice.toml`.
pub fn hidden_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|home| home.is_absolute())
                .map(|home| home.join(".config"))
        })?;
    Some(config.join("gamecore").join("advice.toml"))
}

/// The hidden ids; a missing file hides nothing.
pub fn read_hidden(path: &Path) -> Result<BTreeSet<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str::<HiddenFile>(&text)
            .map(|file| file.hidden)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn write_hidden(path: &Path, hidden: &BTreeSet<String>) -> Result<(), String> {
    let fail = |error: std::io::Error| format!("{}: {error}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let body = toml::to_string(&HiddenFile {
        hidden: hidden.clone(),
    })
    .map_err(|error| error.to_string())?;
    let text = format!(
        "# Tips of 'gamecore advice' that are not to be shown; written by 'gamecore advice \
         hide' and the window.\n{body}"
    );
    let partial = path.with_extension("toml.partial");
    fs::write(&partial, text).map_err(fail)?;
    fs::rename(&partial, path).map_err(fail)
}

#[cfg(test)]
// `..player()` fills in the fields about measuring, which only the feature `measure` has
#[cfg_attr(not(feature = "measure"), allow(clippy::needless_update))]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::BTreeMap;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/advice");

    /// A writable copy of a fixture tree: the source may be read-only (a Nix build), and
    /// opening `/dev/ntsync` needs write access.
    fn copy_of(name: &str) -> TempDir {
        fn copy(from: &Path, to: &Path) {
            fs::create_dir_all(to).unwrap();
            for entry in fs::read_dir(from).unwrap().flatten() {
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy(&entry.path(), &target);
                } else {
                    fs::write(&target, fs::read(entry.path()).unwrap()).unwrap();
                }
            }
        }
        let dir = TempDir::new(&format!("advice-{name}"));
        copy(&Path::new(FIXTURES).join(name), dir.path());
        dir
    }

    fn advice(tree: &TempDir, user: &User) -> Advice {
        check(
            &Roots::under(tree.path()),
            user,
            &BTreeSet::new(),
            &DEFAULT,
            &["wow.exe".to_string(), "427520".to_string()],
        )
    }

    fn outcomes(advice: &Advice) -> BTreeMap<&'static str, Outcome> {
        advice
            .tips
            .iter()
            .map(|tip| (tip.id, tip.outcome))
            .collect()
    }

    fn tip<'a>(advice: &'a Advice, id: &str) -> &'a Tip {
        advice.tips.iter().find(|tip| tip.id == id).unwrap()
    }

    fn copied(tip: &Tip) -> String {
        tip.remedy
            .as_ref()
            .and_then(|remedy| remedy.copy.clone())
            .unwrap_or_default()
    }

    /// What most configurations ask for: the performance profile from [default].
    static DEFAULT: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| vec!["[default]".to_string()]);

    /// A player with MangoHud and no measurement yet.
    fn player() -> User {
        User {
            nofile_hard: Some(524288),
            wayland: true,
            #[cfg(feature = "measure")]
            mangohud: Some("/usr/bin/mangohud".to_string()),
            #[cfg(feature = "measure")]
            flatpak_steam: None,
            #[cfg(feature = "measure")]
            measurements: Ok(Vec::new()),
            #[cfg(feature = "measure")]
            effective: BTreeMap::new(),
        }
    }

    #[cfg(feature = "measure")]
    /// A measurement of `game` in which B (`frequency`) was better by `change` percent, or
    /// with `verdict` none was.
    fn measurement(game: &str, verdict: measure::Verdict) -> Record {
        let comparison = measure::Comparison {
            measure: measure::Measure::Mean,
            a: vec![10.0, 10.1],
            b: vec![9.5, 9.6],
            a_mean: 10.05,
            b_mean: 9.55,
            a_spread: Some(0.7),
            b_spread: Some(0.7),
            change: -4.97,
            margin: Some(0.3),
            rounds: 2,
            verdict,
        };
        Record {
            game: game.to_string(),
            name: format!("Game ({game})"),
            when: 1_796_000_000,
            setting: "x3d_mode".to_string(),
            a: measure::Value {
                label: "cache".to_string(),
                settings: serde_json::json!({"x3d_mode": "cache"}),
            },
            b: measure::Value {
                label: "frequency".to_string(),
                settings: serde_json::json!({"x3d_mode": "frequency"}),
            },
            settle: 10,
            duration: 30,
            log: "/home/u/game.csv".to_string(),
            stretches: Vec::new(),
            comparisons: vec![comparison],
            verdict,
            summary: "no difference larger than the noise between cache and frequency".to_string(),
        }
    }

    #[cfg(feature = "measure")]
    #[test]
    fn steam_as_a_flatpak_needs_mangohud_s_flatpak_extension() {
        let distribution = Distribution::parse("ID=bazzite\nID_LIKE=fedora\n");
        let steam = crate::measure::flatpak::Steam {
            user: false,
            extension: None,
            shares_config: true,
            persists_home: true,
            app_dir: PathBuf::from("/home/alice/.var/app/com.valvesoftware.Steam"),
        };
        // the program on the host does not reach a game in the sandbox
        let user = User {
            flatpak_steam: Some(steam.clone()),
            ..player()
        };
        let check = measuring(&user, &distribution);
        assert_eq!(check.outcome, Outcome::Hint);
        assert!(
            check.found.starts_with(
                "MangoHud is installed (/usr/bin/mangohud); Steam is installed as a Flatpak, but"
            ),
            "{}",
            check.found
        );
        assert_eq!(
            check.remedy.unwrap().copy.as_deref(),
            Some("flatpak install flathub org.freedesktop.Platform.VulkanLayer.MangoHud")
        );
        let extension = "/var/lib/flatpak/runtime/org.freedesktop.Platform.VulkanLayer.MangoHud";
        let user = User {
            mangohud: None,
            flatpak_steam: Some(crate::measure::flatpak::Steam {
                extension: Some(PathBuf::from(extension)),
                ..steam
            }),
            ..player()
        };
        let check = measuring(&user, &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert_eq!(
            check.found,
            format!("Steam is installed as a Flatpak, and MangoHud's Flatpak extension with it ({extension})")
        );
    }

    #[test]
    fn scx_service_on_its_own_is_a_choice_and_next_to_scx_loader_a_hint() {
        let tree = copy_of("cachyos-hints");
        let proc = tree.path().join("proc");
        let distribution = Distribution::read(&Roots::under(tree.path()));
        // scx_loader gone: scx.service alone is fine, and what it means is said
        fs::remove_dir_all(proc.join("702")).unwrap();
        let check = scx_service(&Roots::under(tree.path()), &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert_eq!(
            check.found,
            "scx.service runs scx_cosmos (pid 640); scx_loader is not running. GameCore leaves \
             the scheduler to scx.service: scx_scheduler in a profile is not applied while it \
             runs"
        );
        // a scheduler in another unit (scx_loader's, say) is not scx.service's
        fs::write(
            proc.join("640/cgroup"),
            "0::/system.slice/scx_loader.service\n",
        )
        .unwrap();
        let check = scx_service(&Roots::under(tree.path()), &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert_eq!(check.found, "scx.service runs no scheduler");
    }

    #[test]
    fn the_tips_about_measuring_come_with_the_feature_measure() {
        let ids: Vec<&str> = CATALOGUE.iter().map(|about| about.id).collect();
        let with = cfg!(feature = "measure");
        assert_eq!(ids.contains(&"measuring"), with, "{ids:?}");
        assert_eq!(ids.contains(&"measured"), with, "{ids:?}");
        let tree = copy_of("nixos-fine");
        let advice = advice(&tree, &player());
        assert_eq!(advice.tips.len(), CATALOGUE.len());
    }

    #[test]
    fn every_tip_has_an_id_a_title_and_a_source() {
        let ids: BTreeSet<&str> = CATALOGUE.iter().map(|about| about.id).collect();
        assert_eq!(ids.len(), CATALOGUE.len(), "ids are unique");
        for about in CATALOGUE {
            assert!(
                !about.title.is_empty() && !about.why.is_empty(),
                "{}",
                about.id
            );
            assert!(!about.sources.is_empty(), "{} has no source", about.id);
            for source in about.sources {
                assert!(source.url.starts_with("https://"), "{}", source.url);
                assert!(!source.title.is_empty());
            }
        }
    }

    #[test]
    fn a_well_set_up_machine_has_nothing_to_improve() {
        let tree = copy_of("nixos-fine");
        let advice = advice(&tree, &player());
        assert_eq!(advice.distribution.family, Family::Nixos);
        use Outcome::*;
        assert_eq!(
            outcomes(&advice),
            BTreeMap::from([
                ("ananicy", NotApplicable),
                ("scx-service", NotApplicable),
                ("ntsync", Fine),
                ("fd-limit", NotApplicable),
                ("max-map-count", Fine),
                ("cpufreq-driver", Fine),
                ("nvidia-modeset", Fine),
                ("resizable-bar", Fine),
                ("competitors", Fine),
                ("background-load", Fine),
                ("battery", NotApplicable),
                #[cfg(feature = "measure")]
                ("measuring", Fine),
                #[cfg(feature = "measure")]
                ("measured", NotApplicable),
            ])
        );
        assert_eq!(advice.hints(), 0);
        assert!(tip(&advice, "resizable-bar").found.contains("32 GiB"));
        assert!(tip(&advice, "cpufreq-driver")
            .found
            .contains("amd-pstate-epp"));
        assert!(advice.tips.iter().all(|tip| tip.remedy.is_none()));
    }

    #[test]
    fn an_amd_card_with_its_largest_bar_has_nothing_to_improve() {
        let tree = copy_of("nixos-amd-gpu");
        let advice = advice(&tree, &player());
        assert_eq!(advice.distribution.family, Family::Nixos);
        use Outcome::*;
        assert_eq!(
            outcomes(&advice),
            BTreeMap::from([
                ("ananicy", NotApplicable),
                ("scx-service", NotApplicable),
                ("ntsync", Fine),
                ("fd-limit", NotApplicable),
                ("max-map-count", Fine),
                ("cpufreq-driver", Fine),
                ("nvidia-modeset", NotApplicable),
                ("resizable-bar", Fine),
                ("competitors", Fine),
                ("background-load", Fine),
                ("battery", NotApplicable),
                #[cfg(feature = "measure")]
                ("measuring", Fine),
                #[cfg(feature = "measure")]
                ("measured", NotApplicable),
            ])
        );
        assert_eq!(advice.hints(), 0);
        assert_eq!(
            tip(&advice, "resizable-bar").found,
            "0000:2d:00.0 (AMD): BAR 0 is 16 GiB, the card supports up to 16 GiB"
        );
        // the why is not NVIDIA's alone: an AMD card's owner knows it by AMD's name
        let why = tip(&advice, "resizable-bar").why;
        assert!(why.contains("AMD calls it Smart Access Memory"), "{why}");
        assert!(tip(&advice, "nvidia-modeset").found.contains("not loaded"));
        assert!(advice.tips.iter().all(|tip| tip.remedy.is_none()));
    }

    #[test]
    fn every_tip_has_a_hint_on_a_machine_that_lacks_everything() {
        let tree = copy_of("cachyos-hints");
        let user = User {
            nofile_hard: Some(4096),
            wayland: true,
            #[cfg(feature = "measure")]
            mangohud: None,
            #[cfg(feature = "measure")]
            measurements: Ok(vec![measurement(
                "wow.exe",
                measure::Verdict::Better(measure::Side::B),
            )]),
            ..player()
        };
        let advice = advice(&tree, &user);
        assert_eq!(advice.distribution.family, Family::Arch);
        assert!(
            advice.tips.iter().all(|tip| tip.outcome == Outcome::Hint),
            "{:#?}",
            outcomes(&advice)
        );
        assert_eq!(advice.hints(), CATALOGUE.len());
        assert!(advice.tips.iter().all(|tip| tip.remedy.is_some()));

        let found = |id| tip(&advice, id).found.clone();
        assert!(found("ntsync").contains("/dev/ntsync is missing"));
        assert!(found("ntsync").contains("6.17.9-2-cachyos"));
        assert!(found("fd-limit").contains("4096"));
        assert!(found("max-map-count").contains("65530"));
        assert!(found("cpufreq-driver").contains("acpi-cpufreq"));
        assert!(found("cpufreq-driver").contains("amd_pstate=disable"));
        assert!(found("nvidia-modeset").contains("N"));
        assert!(found("nvidia-modeset").contains("nvidia_drm.modeset=0"));
        assert!(found("resizable-bar").contains("0000:0b:00.0 (NVIDIA)"));
        assert!(found("resizable-bar").contains("256 MiB"));
        assert!(found("resizable-bar").contains("32 GiB"));
        assert!(found("competitors").contains("falcond is running (pid 812)"));
        assert!(found("competitors").contains("auto-cpufreq is running (pid 905)"));
        // ananicy-cpp runs: turn it off; its rule for Wow.exe, its type laid under it, and
        // what that means for sched_ext are said
        let ananicy = tip(&advice, "ananicy");
        assert!(
            ananicy
                .found
                .starts_with("ananicy-cpp is running (pid 833, 1 rule in ")
                && ananicy.found.contains(
                    "; its rules set ioclass, latency_nice, nice; for 1 game it sets priorities, \
                     GameCore leaves those alone: Wow.exe (io_priority, nice); GameCore starts \
                     no sched_ext scheduler that reads what they set"
                ),
            "{}",
            ananicy.found
        );
        assert!(ananicy
            .remedy
            .as_ref()
            .unwrap()
            .text
            .starts_with("Turn it off"));
        assert_eq!(copied(ananicy), "sudo systemctl disable --now ananicy-cpp");
        assert_eq!(
            found("scx-service"),
            "scx.service runs scx_cosmos (pid 640), and scx_loader runs too (pid 702)"
        );
        assert_eq!(
            copied(tip(&advice, "scx-service")),
            "sudo scxcli start default"
        );
        assert!(found("background-load").contains("balance"));
        assert!(found("background-load").contains("mounted on /"));
        #[cfg(feature = "measure")]
        {
            assert!(found("measuring").contains("neither the mangohud program"));
            assert_eq!(
                found("measured"),
                "for Game (wow.exe) x3d_mode = frequency measured better than cache (5.0 % \
                 shorter mean frame time, more than the noise, 2026-11-30)"
            );
            assert_eq!(
                copied(tip(&advice, "measured")),
                "[games.\"wow.exe\"]\nx3d_mode = \"frequency\""
            );
            assert_eq!(
                copied(tip(&advice, "measuring")),
                "sudo pacman -S mangohud lib32-mangohud"
            );
        }

        assert_eq!(
            copied(tip(&advice, "ntsync")),
            "echo ntsync | sudo tee /etc/modules-load.d/ntsync.conf && sudo modprobe ntsync"
        );
        assert!(copied(tip(&advice, "max-map-count")).contains("/etc/sysctl.d/"));
        assert!(copied(tip(&advice, "background-load")).ends_with("btrfs balance pause /"));
        assert!(copied(tip(&advice, "competitors")).contains("systemctl disable --now falcond"));
        assert!(tip(&advice, "resizable-bar")
            .remedy
            .as_ref()
            .unwrap()
            .copy
            .is_none());
    }

    #[test]
    fn most_tips_do_not_apply_to_an_intel_machine_with_an_old_kernel() {
        let tree = copy_of("fedora-old-kernel");
        let user = User {
            nofile_hard: Some(524288),
            wayland: false,
            ..player()
        };
        let advice = advice(&tree, &user);
        assert_eq!(advice.distribution.family, Family::Fedora);
        use Outcome::*;
        assert_eq!(
            outcomes(&advice),
            BTreeMap::from([
                ("ananicy", NotApplicable),
                ("scx-service", NotApplicable),
                ("ntsync", NotApplicable),
                ("fd-limit", Fine),
                ("max-map-count", Fine),
                ("cpufreq-driver", NotApplicable),
                ("nvidia-modeset", NotApplicable),
                ("resizable-bar", NotApplicable),
                ("competitors", Fine),
                ("background-load", NotApplicable),
                ("battery", NotApplicable),
                #[cfg(feature = "measure")]
                ("measuring", Fine),
                #[cfg(feature = "measure")]
                ("measured", NotApplicable),
            ])
        );
        assert!(tip(&advice, "ntsync").found.contains("6.8"));
        assert!(tip(&advice, "cpufreq-driver")
            .found
            .contains("GenuineIntel"));

        // with intel_pstate in use, as on the captured ThinkPad, that is said to be right
        let policy = tree.path().join("sys/devices/system/cpu/cpu0/cpufreq");
        fs::create_dir_all(&policy).unwrap();
        fs::write(policy.join("scaling_driver"), "intel_pstate\n").unwrap();
        let advice = check(
            &Roots::under(tree.path()),
            &user,
            &BTreeSet::new(),
            &DEFAULT,
            &[],
        );
        let driver = tip(&advice, "cpufreq-driver");
        assert_eq!(driver.outcome, NotApplicable);
        assert_eq!(
            driver.found,
            "not an AMD processor (GenuineIntel); the frequency driver is intel_pstate, Intel's \
             own, which is what this processor should use"
        );
    }

    #[test]
    fn a_laptop_on_battery_with_the_performance_profile_gets_a_hint() {
        // the captured ThinkPad: on mains, nothing to say
        let laptop =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware/i5-8350u-laptop");
        let roots = Roots::under(&laptop);
        let tip = |roots: &Roots, performance: &[String]| {
            let advice = check(roots, &player(), &BTreeSet::new(), performance, &[]);
            advice
                .tips
                .into_iter()
                .find(|tip| tip.id == "battery")
                .unwrap()
        };
        let on_mains = tip(&roots, &DEFAULT);
        assert_eq!(on_mains.outcome, Outcome::Fine);
        assert_eq!(on_mains.found, "on AC (BAT0 81 %, BAT1 96 %)");

        // the same laptop with the adapter pulled
        let dir = TempDir::new("advice-battery");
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
        ] {
            fs::create_dir_all(class.join(supply)).unwrap();
            for (file, value) in files {
                fs::write(class.join(supply).join(file), value).unwrap();
            }
        }
        let roots = Roots::under(dir.path());
        let inherited = vec![
            "the built-in default".to_string(),
            "game \"wow.exe\"".to_string(),
        ];
        let on_battery = tip(&roots, &inherited);
        assert_eq!(on_battery.outcome, Outcome::Hint);
        assert_eq!(
            on_battery.found,
            "on battery (BAT0 47 %), and power_profile = \"performance\" is set by the built-in \
             default, game \"wow.exe\""
        );
        assert_eq!(
            on_battery.remedy.unwrap().copy.as_deref(),
            Some("power_profile = \"balanced\"")
        );
        assert!(on_battery.why.contains("power-profiles-daemon"));
        // nobody asks for performance: nothing to improve
        assert_eq!(tip(&roots, &[]).outcome, Outcome::Fine);
        // and a machine without a battery has nothing to do with it
        let desktop = copy_of("nixos-fine");
        assert_eq!(
            tip(&Roots::under(desktop.path()), &DEFAULT).outcome,
            Outcome::NotApplicable
        );
    }

    #[test]
    fn a_device_the_user_cannot_open_is_a_hint() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid(2) has no side effects.
        if unsafe { libc::geteuid() } == 0 {
            return; // root opens it anyway
        }
        let tree = copy_of("nixos-fine");
        let device = tree.path().join("dev/ntsync");
        fs::set_permissions(&device, fs::Permissions::from_mode(0o444)).unwrap();
        let advice = advice(&tree, &player());
        let ntsync = tip(&advice, "ntsync");
        assert_eq!(ntsync.outcome, Outcome::Hint);
        assert!(ntsync.found.contains("cannot open"), "{}", ntsync.found);
        assert!(copied(ntsync).contains("services.udev.extraRules"));
        // without ntsync the file limit matters again
        assert_eq!(tip(&advice, "fd-limit").outcome, Outcome::Fine);
    }

    #[test]
    fn modesetting_off_matters_only_under_wayland() {
        let tree = copy_of("cachyos-hints");
        let x11 = User {
            nofile_hard: Some(524288),
            wayland: false,
            ..player()
        };
        let advice = advice(&tree, &x11);
        let modeset = tip(&advice, "nvidia-modeset");
        assert_eq!(modeset.outcome, Outcome::NotApplicable);
        assert!(modeset.found.contains("Wayland"));
    }

    #[test]
    fn on_nixos_a_remedy_is_a_configuration_line_never_a_command() {
        let tree = copy_of("cachyos-hints");
        fs::write(tree.path().join("etc/os-release"), "ID=nixos\nNAME=NixOS\n").unwrap();
        let user = User {
            nofile_hard: Some(4096),
            wayland: true,
            ..player()
        };
        let advice = advice(&tree, &user);
        // pausing a btrfs balance changes no configuration; everything else is a line for it
        for tip in advice.tips.iter().filter(|tip| tip.id != "background-load") {
            let copy = copied(tip);
            assert!(
                !copy.contains("sudo") && !copy.contains("/etc/"),
                "{}: {copy}",
                tip.id
            );
        }
        assert!(!copied(tip(&advice, "background-load")).contains("/etc/"));
        assert_eq!(
            copied(tip(&advice, "ntsync")),
            "boot.kernelModules = [ \"ntsync\" ];"
        );
        assert_eq!(
            copied(tip(&advice, "max-map-count")),
            "boot.kernel.sysctl.\"vm.max_map_count\" = 1048576;"
        );
        assert_eq!(
            copied(tip(&advice, "cpufreq-driver")),
            "boot.kernelParams = [ \"amd_pstate=active\" ];"
        );
        assert_eq!(
            copied(tip(&advice, "nvidia-modeset")),
            "hardware.nvidia.modesetting.enable = true;"
        );
        assert!(copied(tip(&advice, "fd-limit")).contains("systemd.settings.Manager"));
        assert!(copied(tip(&advice, "competitors")).contains("services.auto-cpufreq.enable"));
    }

    #[test]
    fn kernel_parameters_go_where_the_distribution_keeps_them() {
        let tree = copy_of("cachyos-hints");
        let user = player();
        let param = |os_release: &str| {
            fs::write(tree.path().join("etc/os-release"), os_release).unwrap();
            let advice = advice(&tree, &user);
            tip(&advice, "cpufreq-driver").remedy.clone().unwrap()
        };
        assert_eq!(
            param("ID=fedora\n").copy.unwrap(),
            "sudo grubby --update-kernel=ALL --args=\"amd_pstate=active\""
        );
        assert_eq!(
            param("ID=bazzite\nID_LIKE=\"fedora\"\n").copy.unwrap(),
            "rpm-ostree kargs --append=amd_pstate=active"
        );
        let debian = param("ID=pika\nID_LIKE=\"ubuntu debian\"\n");
        assert!(debian.copy.is_none());
        assert!(debian.text.contains("sudo update-grub"));
        assert!(param("ID=cachyos\nID_LIKE=arch\n")
            .text
            .contains("grub-mkconfig"));
    }

    #[test]
    fn the_family_comes_from_id_and_id_like() {
        let family = |text: &str| Distribution::parse(text).family;
        assert_eq!(family("ID=nixos"), Family::Nixos);
        assert_eq!(family("ID=cachyos\nID_LIKE=arch"), Family::Arch);
        assert_eq!(family("ID=garuda\nID_LIKE=arch"), Family::Arch);
        assert_eq!(family("ID=endeavouros\nID_LIKE=arch"), Family::Arch);
        assert_eq!(family("ID=fedora"), Family::Fedora);
        assert_eq!(
            family("ID=nobara\nID_LIKE=\"rhel centos fedora\""),
            Family::Fedora
        );
        assert_eq!(family("ID=bazzite\nID_LIKE=\"fedora\""), Family::Fedora);
        assert_eq!(family("ID=debian"), Family::Debian);
        assert_eq!(family("ID=ubuntu\nID_LIKE=debian"), Family::Debian);
        assert_eq!(family("ID=pika\nID_LIKE=\"ubuntu debian\""), Family::Debian);
        assert_eq!(
            family("ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\""),
            Family::Other
        );
        assert_eq!(family(""), Family::Other);
        let bazzite =
            Distribution::parse("ID=bazzite\nID_LIKE=\"fedora\"\nPRETTY_NAME=\"Bazzite\"");
        assert!(bazzite.atomic);
        assert_eq!(bazzite.name, "Bazzite");
        assert!(Distribution::parse("ID=fedora\nVARIANT_ID=kinoite").atomic);
        assert!(!Distribution::parse("ID=fedora\nVARIANT_ID=workstation").atomic);
    }

    #[cfg(feature = "measure")]
    #[test]
    fn a_measured_winner_is_a_hint_until_the_profile_has_it() {
        use measure::{Side, Verdict};
        let tree = copy_of("nixos-fine");
        let won = measurement("427520", Verdict::Better(Side::B));
        let user = User {
            measurements: Ok(vec![won.clone()]),
            ..player()
        };
        let first = advice(&tree, &user);
        let measured = tip(&first, "measured");
        assert_eq!(measured.outcome, Outcome::Hint);
        // on NixOS a line of the module's options
        assert_eq!(
            copied(measured),
            "services.gamecore.settings.games.\"427520\".x3d_mode = \"frequency\";"
        );
        assert!(measured.remedy.as_ref().unwrap().text.contains("rebuild"));

        // the running daemon says the profile has it already
        let user = User {
            measurements: Ok(vec![won.clone()]),
            effective: BTreeMap::from([(
                "427520".to_string(),
                serde_json::json!({"x3d_mode": "frequency", "sysfs": {}}),
            )]),
            ..player()
        };
        let measured = tip(&advice(&tree, &user), "measured").clone();
        assert_eq!(measured.outcome, Outcome::Fine);
        assert!(
            measured.found.ends_with("; its profile has it"),
            "{}",
            measured.found
        );

        // no difference beyond the noise: said, nothing to do; the newest result counts
        let mut same = measurement("427520", Verdict::Same);
        same.when += 60;
        let user = User {
            measurements: Ok(vec![won, same]),
            ..player()
        };
        let measured = tip(&advice(&tree, &user), "measured").clone();
        assert_eq!(measured.outcome, Outcome::Fine);
        assert!(measured
            .found
            .contains("no difference larger than the noise"));

        // held at 60 FPS: said as such, and nothing is proposed for the profile
        let mut capped = measurement("427520", Verdict::Capped(60));
        capped.summary = measure::capped_summary(60);
        let user = User {
            measurements: Ok(vec![capped]),
            ..player()
        };
        let measured = tip(&advice(&tree, &user), "measured").clone();
        assert_eq!(measured.outcome, Outcome::Fine);
        assert!(
            measured.found.contains("a steady 60 FPS in every stretch"),
            "{}",
            measured.found
        );
        assert!(measured.remedy.is_none());
        // and so it is kept in measurements.json
        assert_eq!(
            serde_json::to_value(Verdict::Capped(60)).unwrap(),
            serde_json::json!({"capped": 60})
        );

        let user = User {
            measurements: Err("measurements.json: expected value".to_string()),
            ..player()
        };
        let measured = tip(&advice(&tree, &user), "measured").clone();
        assert_eq!(measured.outcome, Outcome::NotApplicable);
        assert!(measured.found.contains("cannot be read"));
    }

    #[test]
    fn hidden_tips_are_checked_but_neither_counted_nor_shown() {
        let tree = copy_of("cachyos-hints");
        let hidden = BTreeSet::from(["ntsync".to_string(), "fd-limit".to_string()]);
        let user = User {
            nofile_hard: Some(4096),
            wayland: true,
            ..player()
        };
        let advice = check(&Roots::under(tree.path()), &user, &hidden, &DEFAULT, &[]);
        assert!(tip(&advice, "ntsync").hidden);
        assert_eq!(tip(&advice, "ntsync").outcome, Outcome::Hint);
        // eleven hints there (ananicy-cpp runs: one, with or without games it names), the two
        // about measuring are none for this player
        assert_eq!(advice.hints(), 9);

        let text = advice.describe(false);
        assert!(text.contains("9 hints:"), "{text}");
        assert!(!text.contains("\nmeasuring – "), "{text}");
        assert!(!text.contains("\nntsync – "));
        assert!(text.contains("Hidden: ntsync, fd-limit"));
        let all = advice.describe(true);
        assert!(all.contains("11 hints:"));
        assert!(
            all.contains("\nntsync – Fast synchronisation for Wine and Proton (ntsync) (hidden)")
        );
        assert!(!all.contains("Hidden:"));
    }

    #[test]
    fn the_text_lists_hints_in_full_and_the_rest_in_one_line() {
        let tree = copy_of("fedora-old-kernel");
        let advice = advice(&tree, &player());
        let text = advice.describe(false);
        assert!(text
            .starts_with("Remedies for: Fedora Linux 40 (Workstation Edition) (Fedora family)\n"));
        assert!(text.contains("No hints: nothing to improve that GameCore knows of."));
        assert!(text.contains("\nFine:\n  fd-limit         "));
        assert!(text.contains("\nNot applicable:\n  ntsync           "));
        assert!(!text.contains("source:"));

        let tree = copy_of("cachyos-hints");
        let text = super::check(
            &Roots::under(tree.path()),
            &player(),
            &BTreeSet::new(),
            &DEFAULT,
            &[],
        )
        .describe(false);
        assert!(text.contains("\nmax-map-count – Memory map limit (vm.max_map_count)\n  found:   "));
        assert!(text.contains(
            "  source:  Fedora change: Increase vm.max_map_count value – https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount\n"
        ));
    }

    #[test]
    fn the_json_names_every_field() {
        let tree = copy_of("cachyos-hints");
        let advice = advice(&tree, &player());
        let value: serde_json::Value = serde_json::from_str(&advice.to_json()).unwrap();
        assert_eq!(value["distribution"]["family"], "arch");
        assert_eq!(value["distribution"]["id"], "cachyos");
        let ntsync = &value["tips"][0];
        assert_eq!(ntsync["id"], "ntsync");
        assert_eq!(ntsync["outcome"], "hint");
        assert_eq!(ntsync["hidden"], false);
        assert!(ntsync["remedy"]["text"].is_string());
        assert!(ntsync["remedy"]["copy"].is_string());
        assert!(ntsync["sources"][0]["url"].is_string());
        assert!(ntsync["found"].is_string() && ntsync["why"].is_string());
        let tree = copy_of("fedora-old-kernel");
        let value: serde_json::Value = serde_json::from_str(
            &super::check(
                &Roots::under(tree.path()),
                &player(),
                &BTreeSet::new(),
                &DEFAULT,
                &[],
            )
            .to_json(),
        )
        .unwrap();
        assert_eq!(value["tips"][0]["outcome"], "not-applicable");
        assert!(value["tips"][0]["remedy"].is_null());
    }

    #[test]
    fn the_hidden_file_is_read_and_written() {
        let dir = TempDir::new("advice-hidden");
        let path = dir.path().join("gamecore/advice.toml");
        assert_eq!(read_hidden(&path).unwrap(), BTreeSet::new());
        let hidden = BTreeSet::from(["thp".to_string(), "ntsync".to_string()]);
        write_hidden(&path, &hidden).unwrap();
        assert_eq!(read_hidden(&path).unwrap(), hidden);
        assert!(fs::read_to_string(&path).unwrap().starts_with("# "));
        fs::write(&path, "hidden = 3\n").unwrap();
        assert!(read_hidden(&path).unwrap_err().contains("advice.toml"));
    }

    #[test]
    fn processes_are_known_by_program_and_by_script() {
        let names = |argv: &[&str]| {
            program_names(&argv.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(names(&["/usr/bin/falcond"]), ["falcond"]);
        assert_eq!(names(&["/nix/store/x/bin/.falcond-wrapped"]), ["falcond"]);
        assert_eq!(
            names(&["/usr/bin/python3", "/usr/bin/auto-cpufreq", "--daemon"]),
            ["python3", "auto-cpufreq"]
        );
        assert_eq!(names(&["python3.12", "-m", "x"]), ["python3.12"]);
        assert!(names(&[]).is_empty());
    }

    #[test]
    fn sizes_are_shown_in_mib_and_gib() {
        assert_eq!(size(256 << 20), "256 MiB");
        assert_eq!(size(32 << 30), "32 GiB");
        assert_eq!(size(16 << 20), "16 MiB");
    }
}
