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

pub const SHADER_CACHE: About = About {
    id: "shader-cache",
    title: "Shader cache size",
    why: "Graphics drivers keep the shaders a game compiled on disk, so that the next start \
          does not compile them again. Mesa (AMD and Intel) keeps at most 1 GB by default, \
          NVIDIA's driver since 460 at most 1024 MB; when a game's shaders need more, the driver \
          deletes old ones and the game compiles them again, which shows as stutter. A cache per \
          game, as Steam's Shader Pre-Caching and Proton-CachyOS or Proton-GE keep it, has a \
          larger limit or none.",
    sources: &[
        Source {
            title: "Mesa documentation: environment variables, MESA_SHADER_CACHE_MAX_SIZE",
            url: "https://docs.mesa3d.org/envvars.html",
        },
        Source {
            title: "Proton-CachyOS README: PROTON_LOCAL_SHADER_CACHE, a cache per game as Steam's \
                    Shader Pre-Caching keeps it",
            url: "https://github.com/CachyOS/proton-cachyos/blob/8a2914096c5f3fdf5e179b75d8cbf03e1241220e/README.md",
        },
        Source {
            title: "umu-protonfixes, setup_local_shader_cache: NVIDIA 10 GiB, Mesa single file",
            url: "https://github.com/Open-Wine-Components/umu-protonfixes/blob/59819f3f9c231810fe191d10e408c1dbcf88d4ca/utilities.py#L73-L118",
        },
        Source {
            title: "umu-launcher: STEAM_COMPAT_SHADER_PATH in the game's prefix",
            url: "https://github.com/Open-Wine-Components/umu-launcher/blob/d0fe3b239e7027989a724209fe94bd261f8e8617/umu/umu_run.py#L290-L296",
        },
        Source {
            title: "NVIDIA driver 460.27.04 release notes: shader disk cache default 1024MB",
            url: "https://forums.developer.nvidia.com/t/linux-solaris-and-freebsd-driver-460-27-04-beta/163730",
        },
        Source {
            title: "NVIDIA forum, an NVIDIA engineer: __GL_SHADER_DISK_CACHE_SKIP_CLEANUP",
            url: "https://forums.developer.nvidia.com/t/opengl-shader-disk-cache-max-size-garbage-collection/60056/18",
        },
        Source {
            title: "GLF OS: MESA_SHADER_CACHE_MAX_SIZE of 12G",
            url: "https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/c1562094a1d82c9920e3ce7c240eccdfb97ca9e3/modules/graphics.nix#L30",
        },
        Source {
            title: "GLF OS: __GL_SHADER_DISK_CACHE_SIZE of 12000000000",
            url: "https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/abbfbcfef081d1ac335e839f1dc4f8c610db2257/modules/nvidia.nix#L65",
        },
    ],
};

pub const DIRTY_WRITEBACK: About = About {
    id: "dirty-writeback",
    title: "Unwritten data in memory (vm.dirty_bytes)",
    why: "By default the kernel lets 20 % of the available memory fill with data that is not \
          on disk yet, and starts writing it in the background at 10 %. With a lot of memory \
          that is many gigabytes, which a large download or installation then writes out in \
          one go, keeping the disk busy for seconds. Writeback throttling, on by default, lets \
          a game's reads pass in between (within 2 ms on an SSD), so this is a hint only where \
          it does not: under the BFQ scheduler, which switches it off, with it switched off, or \
          on a rotating disk, where it aims at 75 ms. Fixed limits in bytes keep the amount \
          small, whatever the size of the memory.",
    sources: &[
        Source {
            title: "Linux kernel documentation: /proc/sys/vm, dirty_bytes and dirty_ratio",
            url: "https://docs.kernel.org/admin-guide/sysctl/vm.html#dirty-bytes",
        },
        Source {
            title: "Linux, mm/page-writeback.c: dirty_background_ratio 10, vm_dirty_ratio 20",
            url: "https://github.com/torvalds/linux/blob/9597c2056e05bd79df9d343a9b42e84a54de1c52/mm/page-writeback.c#L74-L91",
        },
        Source {
            title: "Linux, block/blk-wbt.c: writeback throttling aims at 2 ms reads on SSDs",
            url: "https://github.com/torvalds/linux/blob/1e56f30a73f304fe26a272742c398aedd88a1a6c/block/blk-wbt.c#L799-L808",
        },
        Source {
            title: "Linux, block/bfq-iosched.c: BFQ switches writeback throttling off",
            url: "https://github.com/torvalds/linux/blob/00c2c34ead7e84d6594e20fa37a3c503823f5756/block/bfq-iosched.c#L7352",
        },
        Source {
            title: "GLF OS: vm.dirty_bytes 256 MiB, vm.dirty_background_bytes 64 MiB",
            url: "https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/b4fcd0332ca10d88e5287b958cd1d87f476a852a/modules/boot.nix#L96-L101",
        },
        Source {
            title: "Pop!_OS default settings: vm.dirty_bytes 256 MiB",
            url: "https://github.com/pop-os/default-settings/blob/821dd07407d4535fcfd870877534e69972a0353b/etc/sysctl.d/10-pop-default-settings.conf",
        },
    ],
};

pub const ZRAM_TUNING: About = About {
    id: "zram-tuning",
    title: "Swap settings for zram",
    why: "The kernel's swap defaults are made for a disk. Swap on zram is compressed memory: \
          reading it back is cheap, so reading ahead several pages (vm.page-cluster) only adds \
          delay; the kernel documentation suggests a vm.swappiness above 100 for in-memory \
          swap. Pop!_OS turns off the extra reclaim of vm.watermark_boost_factor (meant against \
          fragmented memory) together with those.",
    sources: &[
        Source {
            title: "Linux kernel documentation: /proc/sys/vm, page-cluster, swappiness, \
                    watermark_boost_factor",
            url: "https://docs.kernel.org/admin-guide/sysctl/vm.html#swappiness",
        },
        Source {
            title: "Pop!_OS: auto-configure zram (swappiness 180, page-cluster 0, \
                    watermark_boost_factor 0)",
            url: "https://github.com/pop-os/default-settings/pull/163",
        },
        Source {
            title: "CachyOS settings: vm.swappiness 100, vm.page-cluster 0",
            url: "https://github.com/CachyOS/CachyOS-Settings/blob/218f5c7de37c6958ed5c999c6792567ba76393d7/usr/lib/sysctl.d/70-cachyos-settings.conf",
        },
    ],
};

pub const NMI_WATCHDOG: About = About {
    id: "nmi-watchdog",
    title: "NMI watchdog (kernel.nmi_watchdog)",
    why: "For information, never a hint: no source shows a gain in games. The hard lockup \
          detector keeps a performance counter of every CPU programmed for its interrupts, so \
          profilers such as perf have one counter less; perf suggests turning it off when it \
          could not count every event. With kernel.nmi_watchdog = 0 the soft lockup detector \
          keeps watching for hangs.",
    sources: &[
        Source {
            title: "Linux kernel documentation: /proc/sys/kernel, nmi_watchdog",
            url: "https://docs.kernel.org/admin-guide/sysctl/kernel.html#nmi-watchdog",
        },
        Source {
            title: "Linux kernel documentation: softlockup and hardlockup detectors",
            url: "https://docs.kernel.org/admin-guide/lockup-watchdogs.html",
        },
        Source {
            title: "perf, tools/perf/util/stat-display.c: \"Try disabling the NMI watchdog\"",
            url: "https://github.com/torvalds/linux/blob/64724095a33fbee805657415a4eb374bef5161c9/tools/perf/util/stat-display.c#L1459-L1464",
        },
        Source {
            title: "CachyOS settings: kernel.nmi_watchdog 0",
            url: "https://github.com/CachyOS/CachyOS-Settings/blob/218f5c7de37c6958ed5c999c6792567ba76393d7/usr/lib/sysctl.d/70-cachyos-settings.conf",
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
    &DIRTY_WRITEBACK,
    &ZRAM_TUNING,
    &CPUFREQ_DRIVER,
    &NVIDIA_MODESET,
    &RESIZABLE_BAR,
    &SHADER_CACHE,
    &COMPETITORS,
    &ANANICY,
    &SCX_SERVICE,
    &BACKGROUND_LOAD,
    &BATTERY,
    // last: the smallest effect of all
    &NMI_WATCHDOG,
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
        (&DIRTY_WRITEBACK, dirty_writeback(roots, &distribution)),
        (&ZRAM_TUNING, zram_tuning(roots, &distribution)),
        (&CPUFREQ_DRIVER, cpufreq_driver(roots, &distribution)),
        (&NVIDIA_MODESET, nvidia_modeset(roots, user, &distribution)),
        (&RESIZABLE_BAR, resizable_bar(roots)),
        (&SHADER_CACHE, shader_cache(roots, games, &distribution)),
        (&COMPETITORS, competitors(roots, &distribution)),
        (&ANANICY, ananicy(roots, games, &distribution)),
        (&SCX_SERVICE, scx_service(roots, &distribution)),
        (&BACKGROUND_LOAD, background_load(roots)),
        (&BATTERY, battery(roots, performance)),
        (&NMI_WATCHDOG, nmi_watchdog(roots)),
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
                // a free setting the profile keeps is left out of the effective profile
                .all(|(name, value)| match &effective[key][name] {
                    serde_json::Value::Null => value == "keep",
                    has => has == value,
                }),
            other => effective[key] == *other,
        })
}

/// Add `settings` to `all`, tables included; what is there already stays.
#[cfg(feature = "measure")]
fn add_settings(all: &mut serde_json::Value, settings: &serde_json::Value) {
    if let (Some(all), Some(settings)) = (all.as_object_mut(), settings.as_object()) {
        for (key, value) in settings {
            match all.get_mut(key) {
                Some(there) => add_settings(there, value),
                None => {
                    all.insert(key.clone(), value.clone());
                }
            }
        }
    }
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
    // per game what to copy, so that each table and key is there once; the newest result first
    let mut winners: Vec<(&str, serde_json::Value)> = Vec::new();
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
                match winners.iter_mut().find(|(game, _)| *game == record.game) {
                    Some((_, all)) => add_settings(all, &winner.settings),
                    None => winners.push((&record.game, winner.settings.clone())),
                }
            }
        }
    }
    if better.is_empty() {
        return Check::fine(said.join("; "));
    }
    let mut copy = Vec::new();
    for (game, settings) in &winners {
        if distribution.family != Family::Nixos {
            copy.push(format!("[games.\"{game}\"]"));
        }
        copy.extend(profile_lines(game, settings, distribution));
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

/// How to set kernel settings (sysctl) on this distribution: one configuration line each on
/// NixOS, else a file in /etc/sysctl.d. `before` leads the text and ends with a space.
fn sysctl_remedy(
    distribution: &Distribution,
    settings: &[(&str, &str)],
    file: &str,
    before: &str,
) -> Remedy {
    let them = if settings.len() == 1 { "it" } else { "them" };
    match distribution.family {
        Family::Nixos => remedy(
            format!("{before}Set {them} in your configuration and rebuild:"),
            Some(
                settings
                    .iter()
                    .map(|(key, value)| format!("boot.kernel.sysctl.\"{key}\" = {value};"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        ),
        _ => remedy(
            format!("{before}Set {them} now and at every boot:"),
            Some(format!(
                "printf '{}' | sudo tee /etc/sysctl.d/{file} && sudo sysctl --system",
                settings
                    .iter()
                    .map(|(key, value)| format!("{key} = {value}\\n"))
                    .collect::<String>()
            )),
        ),
    }
}

fn read_number(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

/// `MemTotal` of /proc/meminfo, in bytes.
fn memory_total(roots: &Roots) -> Option<u64> {
    fs::read_to_string(roots.proc.join("meminfo"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|kib| kib << 10)
}

/// `bytes` in GiB with one decimal, for amounts that are rarely whole.
fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// From this much memory on (MemTotal in GiB: a machine with 32 GiB shows a little less, as the
/// firmware and the graphics keep some) the default ratios let more than 6 GiB of unwritten data
/// collect. That is more than ten seconds of writing for a SATA SSD, whose link carries at most
/// 600 MB/s.
const MANY_GIB: u64 = 30;
/// What GLF OS sets: 256 MiB, and 64 MiB to start writing in the background.
const DIRTY_BYTES: &str = "268435456";
const DIRTY_BACKGROUND_BYTES: &str = "67108864";

fn dirty_writeback(roots: &Roots, distribution: &Distribution) -> Check {
    let Some(total) = memory_total(roots) else {
        return Check::not_applicable("the size of the memory could not be read (/proc/meminfo)");
    };
    let vm = roots.proc.join("sys/vm");
    let read = |name: &str| read_number(&vm.join(name));
    let (Some(bytes), Some(ratio), Some(background_bytes), Some(background_ratio)) = (
        read("dirty_bytes"),
        read("dirty_ratio"),
        read("dirty_background_bytes"),
        read("dirty_background_ratio"),
    ) else {
        return Check::not_applicable("vm.dirty_bytes and vm.dirty_ratio could not be read");
    };
    let memory = gib(total);
    if total < MANY_GIB << 30 {
        return Check::not_applicable(format!(
            "{memory} of memory: the tip is for machines with 32 GiB or more, where the default \
             ratios come to many gigabytes"
        ));
    }
    // the kernel reads the one of each pair that is not 0
    let describe = |name: &str, bytes: u64, ratio_name: &str, ratio: u64| {
        if bytes != 0 {
            format!("{name} is {}", size(bytes))
        } else {
            format!(
                "{ratio_name} is {ratio} % (up to {} of {memory})",
                gib(total / 100 * ratio)
            )
        }
    };
    let found = format!(
        "{}, {}",
        describe("vm.dirty_bytes", bytes, "vm.dirty_ratio", ratio),
        describe(
            "vm.dirty_background_bytes",
            background_bytes,
            "vm.dirty_background_ratio",
            background_ratio
        )
    );
    if bytes != 0 && background_bytes != 0 {
        return Check::fine(found);
    }
    let Some(unshielded) = unshielded_disks(roots) else {
        return Check::not_applicable(format!(
            "unknown: no disk could be read in /sys/block; {found}"
        ));
    };
    if unshielded.is_empty() {
        return Check::fine(format!(
            "{found}; writeback throttling lets reads pass on every disk"
        ));
    }
    Check::hint(
        format!(
            "{found}; reads are not shielded on {}",
            unshielded.join(", ")
        ),
        sysctl_remedy(
            distribution,
            &[
                ("vm.dirty_bytes", DIRTY_BYTES),
                ("vm.dirty_background_bytes", DIRTY_BACKGROUND_BYTES),
            ],
            "99-dirty-bytes.conf",
            "Limit the unwritten data to 256 MiB and start writing it in the background at 64 \
             MiB, as GLF OS does; the ratios then read 0. ",
        ),
    )
}

/// The disks whose reads writeback throttling does not shield, each with the reason: the BFQ
/// scheduler switches it off (block/bfq-iosched.c), `wbt_lat_usec` 0 or missing means it is
/// off, and on a rotating disk it aims at 75 ms (block/blk-wbt.c). None: no disk could be
/// read. Loop, RAM, zram, device-mapper, RAID and optical devices are not disks of their own.
fn unshielded_disks(roots: &Roots) -> Option<Vec<String>> {
    const NOT_DISKS: [&str; 7] = ["loop", "ram", "zram", "dm-", "md", "sr", "nbd"];
    let mut names: Vec<String> = fs::read_dir(roots.sys.join("block"))
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !NOT_DISKS.iter().any(|prefix| name.starts_with(prefix)))
        .collect();
    names.sort();
    let mut read = 0;
    let mut unshielded = Vec::new();
    for name in names {
        let queue = roots.sys.join("block").join(&name).join("queue");
        let Some(scheduler) = read_trimmed(&queue.join("scheduler")) else {
            continue;
        };
        read += 1;
        let why = if scheduler.contains("[bfq]") {
            "BFQ scheduler"
        } else if read_number(&queue.join("wbt_lat_usec")).unwrap_or(0) == 0 {
            "writeback throttling off"
        } else if read_trimmed(&queue.join("rotational")).as_deref() == Some("1") {
            "rotating disk"
        } else {
            continue;
        };
        unshielded.push(format!("{name} ({why})"));
    }
    (read > 0).then_some(unshielded)
}

/// From here on the kernel documentation counts swap as in memory, cheaper than the files.
const SWAPPINESS_IN_MEMORY: u64 = 100;

fn zram_tuning(roots: &Roots, distribution: &Distribution) -> Check {
    let Ok(swaps) = fs::read_to_string(roots.proc.join("swaps")) else {
        return Check::not_applicable("/proc/swaps could not be read");
    };
    // the first line names the columns
    let (zram, other): (Vec<&str>, Vec<&str>) = swaps
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .partition(|device| device.starts_with("/dev/zram"));
    if zram.is_empty() {
        return Check::not_applicable(if other.is_empty() {
            "no swap is in use".to_string()
        } else {
            format!("swap is not on zram ({})", other.join(", "))
        });
    }
    let zram = zram.join(", ");
    if !other.is_empty() {
        return Check::not_applicable(format!(
            "swap is on zram ({zram}) and on {}: the values of this tip are for zram alone",
            other.join(", ")
        ));
    }
    let vm = roots.proc.join("sys/vm");
    let mut seen = Vec::new();
    let mut off = Vec::new();
    let mut fix = Vec::new();
    for (key, file, wanted) in [
        ("vm.swappiness", "swappiness", "180"),
        ("vm.page-cluster", "page-cluster", "0"),
        ("vm.watermark_boost_factor", "watermark_boost_factor", "0"),
    ] {
        let Some(value) = read_number(&vm.join(file)) else {
            continue;
        };
        let differs = if file == "swappiness" {
            value < SWAPPINESS_IN_MEMORY
        } else {
            value != 0
        };
        seen.push(format!("{key} is {value}"));
        if differs {
            off.push(if file == "swappiness" {
                format!("{key} is {value}, below {SWAPPINESS_IN_MEMORY}")
            } else {
                format!("{key} is {value}")
            });
            fix.push((key, wanted));
        }
    }
    if seen.is_empty() {
        return Check::not_applicable(format!(
            "swap is on zram ({zram}), but its settings could not be read"
        ));
    }
    // watermark_boost_factor 0 is Pop!_OS's choice, without a measurement behind it: named
    // with the others, never a hint of its own
    if fix
        .iter()
        .all(|(key, _)| *key == "vm.watermark_boost_factor")
    {
        return Check::fine(format!("swap is on zram ({zram}); {}", seen.join(", ")));
    }
    Check::hint(
        format!("swap is on zram ({zram}), but {}", off.join(", ")),
        sysctl_remedy(
            distribution,
            &fix,
            "99-zram.conf",
            "Use the values Pop!_OS sets with zram: vm.swappiness 180 (above 100 tells the \
             kernel that swapping costs less than reading files back), vm.page-cluster 0 and, \
             without a measurement behind it, vm.watermark_boost_factor 0. Only the ones that \
             differ here are listed. ",
        ),
    )
}

/// The maker of a display controller by its PCI vendor id.
fn graphics_vendor(id: &str) -> Option<&'static str> {
    match id {
        "0x10de" => Some("NVIDIA"),
        "0x1002" => Some("AMD"),
        "0x8086" => Some("Intel"),
        _ => None,
    }
}

/// The makers of the display controllers (PCI class 0x03) in /sys/bus/pci/devices.
fn graphics_vendors(roots: &Roots) -> BTreeSet<&'static str> {
    fs::read_dir(roots.sys.join("bus/pci/devices"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            read_trimmed(&entry.path().join("class")).is_some_and(|class| class.starts_with("0x03"))
        })
        .filter_map(|entry| graphics_vendor(&read_trimmed(&entry.path().join("vendor"))?))
        .collect()
}

/// The parent of a process, from `/proc/<pid>/stat` (the field after the name in brackets).
fn parent_pid(proc_root: &Path, pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(proc_root.join(pid.to_string()).join("stat")).ok()?;
    stat[stat.rfind(')')? + 1..]
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// The games running now, by key, with their processes: Steam's reaper of a game
/// (`SteamLaunch AppId=`, not its install scripts) or a program a game profile names, each
/// with every process started below it – the game itself runs further down than the reaper,
/// and a variable from Steam's launch options is only set there.
fn running_games(roots: &Roots, games: &[String]) -> Vec<(String, Vec<u32>)> {
    use crate::scanner;
    let procs = scanner::read_procs(&roots.proc, 0);
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for proc in &procs {
        if let Some(parent) = parent_pid(&roots.proc, proc.pid) {
            children.entry(parent).or_default().push(proc.pid);
        }
    }
    let mut taken = BTreeSet::new();
    let mut found = Vec::new();
    for proc in &procs {
        if taken.contains(&proc.pid) {
            continue;
        }
        let key = match scanner::steam_appid(&proc.argv) {
            Some(_) if scanner::steam_install(&proc.argv) => continue,
            Some(id) => id.to_string(),
            None => {
                let name = scanner::process_name(&proc.argv);
                if !games.contains(&name) {
                    continue;
                }
                name
            }
        };
        let mut pids = vec![proc.pid];
        let mut next = 0;
        while let Some(pid) = pids.get(next).copied() {
            for child in children.get(&pid).into_iter().flatten() {
                if !pids.contains(child) {
                    pids.push(*child);
                }
            }
            next += 1;
        }
        taken.extend(pids.iter().copied());
        found.push((key, pids));
    }
    found
}

/// Mesa's default size, and NVIDIA's since driver 460 (1024 MB): a limit up to this one
/// changes nothing.
const SHADER_CACHE_DEFAULT: u64 = 1 << 30;
const MESA_CACHE_SIZE: &str = "MESA_SHADER_CACHE_MAX_SIZE";
const NVIDIA_CACHE_SIZE: &str = "__GL_SHADER_DISK_CACHE_SIZE";
const NVIDIA_SKIP_CLEANUP: &str = "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP";
/// Asks Proton-CachyOS and Proton-GE for a shader cache per game, as Steam's Pre-Caching keeps.
const PROTON_LOCAL: &str = "PROTON_LOCAL_SHADER_CACHE";
/// Mesa's single-file cache, which Steam can choose per game: it has no size limit.
const MESA_SINGLE_FILE: &str = "MESA_DISK_CACHE_SINGLE_FILE";
/// What GLF OS sets, in each driver's notation.
const MESA_SIZE_SET: &str = "12G";
const NVIDIA_SIZE_SET: &str = "12000000000";

/// Mesa's notation: a number with `K`, `M` or `G` after it; without one, gigabytes.
fn mesa_size(value: &str) -> Option<u64> {
    let value = value.trim();
    let (number, shift) = match value.char_indices().last()? {
        (at, 'K' | 'k') => (&value[..at], 10),
        (at, 'M' | 'm') => (&value[..at], 20),
        (at, 'G' | 'g') => (&value[..at], 30),
        _ => (value, 30),
    };
    number.trim().parse::<u64>().ok()?.checked_mul(1 << shift)
}

/// NVIDIA's notation: bytes.
fn nvidia_size(value: &str) -> Option<u64> {
    value.trim().parse().ok()
}

/// How one cache size variable stands in a game's processes: the largest size any of them
/// has (where it was set, every process below has it too), else the first value as written.
/// `Ok` when it raises the default.
fn cache_size(
    environs: &[std::collections::HashMap<String, String>],
    name: &str,
    parse: fn(&str) -> Option<u64>,
) -> Result<String, String> {
    let values: Vec<&String> = environs.iter().filter_map(|env| env.get(name)).collect();
    let largest = values
        .iter()
        .filter_map(|value| Some((parse(value)?, *value)))
        .max_by_key(|(bytes, _)| *bytes);
    match (largest, values.first()) {
        (Some((bytes, value)), _) if bytes > SHADER_CACHE_DEFAULT => {
            Ok(format!("{name} is {value}"))
        }
        (Some((_, value)), _) => Err(format!("{name} is {value}, no more than the default")),
        (None, Some(value)) => Err(format!("{name} is \"{value}\", which is not a size")),
        (None, None) => Err(format!("{name} is not set")),
    }
}

fn shader_cache(roots: &Roots, games: &[String], distribution: &Distribution) -> Check {
    let vendors = graphics_vendors(roots);
    let mesa = vendors.contains("AMD") || vendors.contains("Intel");
    let nvidia = vendors.contains("NVIDIA");
    if !mesa && !nvidia {
        return Check::not_applicable(
            "no graphics by AMD, Intel or NVIDIA was found in /sys/bus/pci/devices",
        );
    }
    let running = running_games(roots, games);
    let Some((key, pids)) = running.first() else {
        return Check::not_applicable(
            "unknown while no game runs: the limit is read from the environment of a running \
             game, so ask again while one runs",
        );
    };
    // only the user's own processes can be read; a game is theirs
    let environs: Vec<_> = pids
        .iter()
        .map(|pid| crate::scanner::read_environ(&roots.proc, *pid))
        .filter(|env| !env.is_empty())
        .collect();
    let game = format!(
        "game {key} (pid {}{})",
        pids[0],
        match pids.len() {
            1 => String::new(),
            2 => " and 1 process below it".to_string(),
            count => format!(" and {} processes below it", count - 1),
        }
    );
    if environs.is_empty() {
        return Check::not_applicable(format!(
            "unknown: the environment of the running {game} could not be read"
        ));
    }
    let mut seen = Vec::new();
    let mut small = Vec::new();
    if mesa {
        // Mesa reads a boolean option as 1, true, yes or y
        let single_file = environs.iter().any(|env| {
            env.get(MESA_SINGLE_FILE).is_some_and(|value| {
                ["1", "true", "yes", "y"].contains(&value.trim().to_lowercase().as_str())
            })
        });
        if single_file {
            seen.push(format!(
                "{MESA_SINGLE_FILE} is set (Mesa's single-file cache has no size limit)"
            ));
        } else {
            match cache_size(&environs, MESA_CACHE_SIZE, mesa_size) {
                Ok(text) => seen.push(text),
                Err(text) => {
                    seen.push(text);
                    small.push(MESA_CACHE_SIZE);
                }
            }
        }
    }
    if nvidia {
        let unlimited = environs.iter().any(|env| {
            env.get(NVIDIA_SKIP_CLEANUP)
                .is_some_and(|value| value == "1")
        });
        if unlimited {
            seen.push(format!("{NVIDIA_SKIP_CLEANUP} is 1 (no limit)"));
        } else {
            match cache_size(&environs, NVIDIA_CACHE_SIZE, nvidia_size) {
                Ok(text) => seen.push(text),
                Err(text) => {
                    seen.push(text);
                    small.push(NVIDIA_CACHE_SIZE);
                }
            }
        }
    }
    // the Proton that runs the game, and whether it keeps a cache per game on request
    let proton = proton_of(roots, pids, &environs);
    let mut found = format!("in the running {game}: {}", seen.join("; "));
    if let Some(proton) = &proton {
        found.push_str(&format!("; Proton: {}", proton.name));
    }
    if small.is_empty() {
        return Check::fine(found);
    }
    let steam = environs.iter().any(|env| env.contains_key("SteamAppId"))
        || crate::scanner::read_proc(&roots.proc, pids[0], 0)
            .is_some_and(|proc| crate::scanner::steam_appid(&proc.argv).is_some());
    let asked = environs.iter().any(|env| {
        env.get(PROTON_LOCAL)
            .is_some_and(|value| value.trim() == "1")
    });
    let fix = match &proton {
        // a cache per game, as Steam's Shader Pre-Caching keeps one
        Some(proton) if proton.local_cache && !asked => {
            let mut text = format!(
                "{} keeps a shader cache per game when {PROTON_LOCAL}=1 is set, as Steam's \
                 Shader Pre-Caching does: NVIDIA's limit there is 10 GiB, Mesa's single-file \
                 cache has none, and values already set win. It works the same under umu and \
                 Faugus.",
                proton.name
            );
            if steam {
                text.push_str(
                    " In Steam, turning on Shader Pre-Caching (Settings, Downloads) gives each \
                     game its cache as well.",
                );
            }
            session_variables(
                distribution,
                &text,
                &[(PROTON_LOCAL, "1")],
                "90-proton-shader-cache.conf",
            )
        }
        // official Proton, a native game, or the cache per game already asked for
        _ => {
            let mut text = String::new();
            if steam && !asked {
                text.push_str(
                    "Turning on Steam's Shader Pre-Caching (Settings, Downloads) gives each game \
                     a cache of its own. ",
                );
            }
            text.push_str(
                "Or raise the limit for the whole session to 12 GB, the value of GLF OS; the \
                 cache only takes the space its shaders need.",
            );
            if small.contains(&NVIDIA_CACHE_SIZE) {
                text.push_str(&format!(
                    " For NVIDIA, {NVIDIA_SKIP_CLEANUP}=1 removes the limit altogether, as an \
                     NVIDIA engineer wrote; NVIDIA's README does not document it."
                ));
            }
            let settings: Vec<(&str, &str)> = small
                .iter()
                .map(|name| {
                    let value = if *name == MESA_CACHE_SIZE {
                        MESA_SIZE_SET
                    } else {
                        NVIDIA_SIZE_SET
                    };
                    (*name, value)
                })
                .collect();
            session_variables(distribution, &text, &settings, "90-shader-cache.conf")
        }
    };
    Check::hint(found, fix)
}

/// How to set variables for the desktop session: `environment.sessionVariables` on NixOS,
/// else a file of its own in systemd's environment.d, written whole on every run.
fn session_variables(
    distribution: &Distribution,
    text: &str,
    settings: &[(&str, &str)],
    file: &str,
) -> Remedy {
    let them = if settings.len() == 1 { "it" } else { "them" };
    match distribution.family {
        Family::Nixos => remedy(
            format!(
                "{text} Set {them} for your session in your configuration, rebuild, log in \
                 again and restart Steam or the launcher:"
            ),
            Some(format!(
                "environment.sessionVariables = {{\n{}}};",
                settings
                    .iter()
                    .map(|(name, value)| format!("  {name} = \"{value}\";\n"))
                    .collect::<String>()
            )),
        ),
        _ => remedy(
            format!(
                "{text} Set {them} for your desktop session in systemd's environment.d, log \
                 out and in again and restart Steam or the launcher:"
            ),
            Some(format!(
                "sudo mkdir -p /etc/environment.d && printf '{}' | sudo tee \
                 /etc/environment.d/{file}",
                settings
                    .iter()
                    .map(|(name, value)| format!("{name}={value}\\n"))
                    .collect::<String>()
            )),
        ),
    }
}

/// A Proton found for a running game.
struct Proton {
    /// The name of its folder: "Proton-CachyOS Latest", "GE-Proton10-27", "Proton 10.0".
    name: String,
    /// Its `proton` script knows PROTON_LOCAL_SHADER_CACHE (Proton-CachyOS, Proton-GE).
    local_cache: bool,
}

/// The Proton of a game: the folder Steam or umu names in `STEAM_COMPAT_TOOL_PATHS` or
/// `PROTONPATH`, or the `proton` script on a command line below the reaper, if it holds a
/// `proton` script. That script is read to see whether it knows PROTON_LOCAL_SHADER_CACHE.
fn proton_of(
    roots: &Roots,
    pids: &[u32],
    environs: &[std::collections::HashMap<String, String>],
) -> Option<Proton> {
    let from_env = environs.iter().flat_map(|env| {
        let tools = env
            .get("STEAM_COMPAT_TOOL_PATHS")
            .map(|paths| paths.split(':').map(PathBuf::from).collect::<Vec<_>>())
            .unwrap_or_default();
        tools
            .into_iter()
            .chain(env.get("PROTONPATH").map(PathBuf::from))
    });
    let from_argv = pids
        .iter()
        .filter_map(|pid| crate::scanner::read_proc(&roots.proc, *pid, 0))
        .flat_map(|proc| proc.argv)
        .filter(|arg| arg.ends_with("/proton"))
        .filter_map(|arg| Path::new(&arg).parent().map(Path::to_path_buf));
    from_env.chain(from_argv).find_map(|dir| {
        let script = fs::read_to_string(dir.join("proton")).ok()?;
        Some(Proton {
            name: dir.file_name()?.to_string_lossy().into_owned(),
            local_cache: script.contains(PROTON_LOCAL),
        })
    })
}

/// Information only, never a hint: no source shows a gain in games, which design.md point 20
/// asks of a tip; turning it off only frees a performance counter for profiling.
fn nmi_watchdog(roots: &Roots) -> Check {
    match read_trimmed(&roots.proc.join("sys/kernel/nmi_watchdog")).as_deref() {
        None => Check::not_applicable(
            "this kernel has no NMI watchdog to switch (no kernel.nmi_watchdog)",
        ),
        Some("0") => Check::fine("kernel.nmi_watchdog is 0: the hard lockup detector is off"),
        Some(value) => Check::fine(format!(
            "kernel.nmi_watchdog is {value}: the hard lockup detector runs, which costs games \
             nothing known; 0 frees a performance counter for profiling"
        )),
    }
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
        let vendor = read_trimmed(&device.join("vendor"))
            .and_then(|id| graphics_vendor(&id))
            .unwrap_or("graphics card");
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
                ("dirty-writeback", Fine),
                ("zram-tuning", Fine),
                ("cpufreq-driver", Fine),
                ("nvidia-modeset", Fine),
                ("resizable-bar", Fine),
                ("shader-cache", Fine),
                ("competitors", Fine),
                ("background-load", Fine),
                ("battery", NotApplicable),
                ("nmi-watchdog", Fine),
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
                ("dirty-writeback", NotApplicable),
                ("zram-tuning", NotApplicable),
                ("cpufreq-driver", Fine),
                ("nvidia-modeset", NotApplicable),
                ("resizable-bar", Fine),
                ("shader-cache", Fine),
                ("competitors", Fine),
                ("background-load", Fine),
                ("battery", NotApplicable),
                ("nmi-watchdog", Fine),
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
        // all but nmi-watchdog, which is information only
        let tips = || advice.tips.iter().filter(|tip| tip.id != "nmi-watchdog");
        assert!(
            tips().all(|tip| tip.outcome == Outcome::Hint),
            "{:#?}",
            outcomes(&advice)
        );
        assert_eq!(advice.hints(), CATALOGUE.len() - 1);
        assert!(tips().all(|tip| tip.remedy.is_some()));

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
                ("dirty-writeback", NotApplicable),
                ("zram-tuning", NotApplicable),
                ("cpufreq-driver", NotApplicable),
                ("nvidia-modeset", NotApplicable),
                ("resizable-bar", NotApplicable),
                ("shader-cache", NotApplicable),
                ("competitors", Fine),
                ("background-load", NotApplicable),
                ("battery", NotApplicable),
                ("nmi-watchdog", NotApplicable),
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
    fn several_measured_winners_make_one_table_per_game() {
        use measure::{Side, Verdict};
        let won = |game: &str, setting: &str, settings: serde_json::Value, when: u64| {
            let mut record = measurement(game, Verdict::Better(Side::B));
            record.setting = setting.to_string();
            record.b.settings = settings;
            record.when = when;
            record
        };
        let user = User {
            measurements: Ok(vec![
                won(
                    "wow.exe",
                    "x3d_mode",
                    serde_json::json!({"x3d_mode": "frequency"}),
                    1,
                ),
                won("7", "x3d_mode", serde_json::json!({"x3d_mode": "cache"}), 2),
                won(
                    "wow.exe",
                    "scx_mode",
                    serde_json::json!({"scx_scheduler": "scx_lavd", "scx_mode": "gaming"}),
                    3,
                ),
                won(
                    "wow.exe",
                    "scx_scheduler",
                    serde_json::json!({"scx_scheduler": "scx_lavd", "scx_mode": "auto"}),
                    4,
                ),
            ]),
            ..player()
        };
        let arch = Distribution::parse("ID=arch");
        let check = measured(&user, &arch);
        let copy = check.remedy.unwrap().copy.unwrap();
        assert_eq!(copy.matches("[games.\"wow.exe\"]").count(), 1, "{copy}");
        let config = crate::config::Config::parse(&copy).unwrap();
        let wow = &config.games["wow.exe"].layer;
        assert_eq!(
            wow.scx_mode,
            Some(crate::profile::ScxMode::Auto),
            "the newest counts"
        );
        assert_eq!(wow.x3d_mode, Some(crate::config::X3dMode::Frequency));
        assert!(config.games.contains_key("7"));
    }

    #[cfg(feature = "measure")]
    #[test]
    fn a_free_setting_measured_best_when_kept_is_no_hint() {
        let keep = serde_json::json!({"units": {"nix-daemon.service": "keep"}});
        assert!(has_already(&serde_json::json!({"units": {}}), &keep));
        assert!(has_already(&serde_json::json!({}), &keep));
        let frozen = serde_json::json!({"units": {"nix-daemon.service": "frozen"}});
        assert!(!has_already(&frozen, &keep));
        assert!(!has_already(&serde_json::json!({}), &frozen));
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
        // fourteen hints there (ananicy-cpp runs: one, with or without games it names; the
        // Steam game is one without a profile), the two about measuring are none for this player
        assert_eq!(advice.hints(), 12);

        let text = advice.describe(false);
        assert!(text.contains("12 hints:"), "{text}");
        assert!(!text.contains("\nmeasuring – "), "{text}");
        assert!(!text.contains("\nntsync – "));
        assert!(text.contains("Hidden: ntsync, fd-limit"));
        let all = advice.describe(true);
        assert!(all.contains("14 hints:"));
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

    /// A process in a fake /proc: its command line, its parent and its environment.
    fn process(proc: &Path, pid: u32, parent: u32, argv: &[&str], environ: &[&str]) {
        crate::testutil::fake_proc(proc, pid, argv);
        let dir = proc.join(pid.to_string());
        fs::write(
            dir.join("stat"),
            format!("{pid} (x y) S {parent} {pid} {pid} 0 -1 4194560 0 0\n"),
        )
        .unwrap();
        let mut bytes = environ.join("\0").into_bytes();
        bytes.push(0);
        fs::write(dir.join("environ"), bytes).unwrap();
    }

    const REAPER: &[&str] = &[
        "/home/alice/.local/share/Steam/ubuntu12_32/reaper",
        "SteamLaunch",
        "AppId=427520",
        "--",
        "/home/alice/.local/share/Steam/steamapps/common/Game/bin/game",
    ];

    #[test]
    fn every_new_tip_has_its_hint_on_the_machine_that_lacks_everything() {
        let tree = copy_of("cachyos-hints");
        let advice = advice(&tree, &player());
        let found = |id| tip(&advice, id).found.clone();
        assert_eq!(
            found("dirty-writeback"),
            "vm.dirty_ratio is 20 % (up to 6.2 GiB of 31.2 GiB), vm.dirty_background_ratio is \
             10 % (up to 3.1 GiB of 31.2 GiB); reads are not shielded on sda (BFQ scheduler)"
        );
        assert_eq!(
            copied(tip(&advice, "dirty-writeback")),
            "printf 'vm.dirty_bytes = 268435456\\nvm.dirty_background_bytes = 67108864\\n' | \
             sudo tee /etc/sysctl.d/99-dirty-bytes.conf && sudo sysctl --system"
        );
        assert_eq!(
            found("zram-tuning"),
            "swap is on zram (/dev/zram0), but vm.swappiness is 60, below 100, vm.page-cluster \
             is 3, vm.watermark_boost_factor is 15000"
        );
        assert_eq!(
            found("shader-cache"),
            "in the running game 427520 (pid 2200 and 1 process below it): \
             __GL_SHADER_DISK_CACHE_SIZE is not set"
        );
        assert_eq!(
            copied(tip(&advice, "shader-cache")),
            "sudo mkdir -p /etc/environment.d && printf '__GL_SHADER_DISK_CACHE_SIZE=12000000000\\n' \
             | sudo tee /etc/environment.d/90-shader-cache.conf"
        );
        let text = &tip(&advice, "shader-cache").remedy.as_ref().unwrap().text;
        assert!(
            text.contains("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1"),
            "{text}"
        );
        // information only: running, but no hint
        let nmi = tip(&advice, "nmi-watchdog");
        assert_eq!(nmi.outcome, Outcome::Fine);
        assert!(nmi
            .found
            .starts_with("kernel.nmi_watchdog is 1: the hard lockup detector runs"));
        assert!(nmi.remedy.is_none());
    }

    #[test]
    fn on_nixos_the_new_tips_are_configuration_lines() {
        let tree = copy_of("cachyos-hints");
        fs::write(tree.path().join("etc/os-release"), "ID=nixos\nNAME=NixOS\n").unwrap();
        let advice = advice(&tree, &player());
        assert_eq!(
            copied(tip(&advice, "dirty-writeback")),
            "boot.kernel.sysctl.\"vm.dirty_bytes\" = 268435456;\n\
             boot.kernel.sysctl.\"vm.dirty_background_bytes\" = 67108864;"
        );
        assert_eq!(
            copied(tip(&advice, "zram-tuning")),
            "boot.kernel.sysctl.\"vm.swappiness\" = 180;\n\
             boot.kernel.sysctl.\"vm.page-cluster\" = 0;\n\
             boot.kernel.sysctl.\"vm.watermark_boost_factor\" = 0;"
        );
        assert_eq!(
            copied(tip(&advice, "shader-cache")),
            "environment.sessionVariables = {\n  __GL_SHADER_DISK_CACHE_SIZE = \"12000000000\";\n};"
        );
    }

    #[test]
    fn the_shader_cache_is_read_from_a_running_game_and_never_guessed() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let proc = tree.path().join("proc");
        let distribution = Distribution::read(&roots);
        let games = ["wow.exe".to_string()];
        // no game: unknown, no hint
        fs::remove_dir_all(proc.join("2200")).unwrap();
        fs::remove_dir_all(proc.join("2201")).unwrap();
        let check = shader_cache(&roots, &games, &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert!(
            check.found.starts_with("unknown while no game runs"),
            "{}",
            check.found
        );
        // the install scripts of a game are no game
        let install = [&REAPER[..3], &["Install=1"], &REAPER[3..]].concat();
        process(&proc, 3000, 1, &install, &["HOME=/home/alice"]);
        assert_eq!(
            shader_cache(&roots, &games, &distribution).outcome,
            Outcome::NotApplicable
        );
        fs::remove_dir_all(proc.join("3000")).unwrap();
        // set in Steam's launch options: only the game below the reaper has it
        process(&proc, 3100, 1, REAPER, &["HOME=/home/alice"]);
        process(
            &proc,
            3101,
            3100,
            &["/bin/sh", "-c", "x"],
            &["HOME=/home/alice"],
        );
        process(
            &proc,
            3102,
            3101,
            &["/home/alice/game"],
            &[
                "HOME=/home/alice",
                "__GL_SHADER_DISK_CACHE_SIZE=12000000000",
            ],
        );
        let check = shader_cache(&roots, &games, &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert_eq!(
            check.found,
            "in the running game 427520 (pid 3100 and 2 processes below it): \
             __GL_SHADER_DISK_CACHE_SIZE is 12000000000"
        );
        // the default size, or the cleanup switched off
        process(
            &proc,
            3102,
            3101,
            &["/home/alice/game"],
            &["__GL_SHADER_DISK_CACHE_SIZE=1073741824"],
        );
        let check = shader_cache(&roots, &games, &distribution);
        assert_eq!(check.outcome, Outcome::Hint);
        assert!(
            check
                .found
                .ends_with("__GL_SHADER_DISK_CACHE_SIZE is 1073741824, no more than the default"),
            "{}",
            check.found
        );
        process(
            &proc,
            3102,
            3101,
            &["/home/alice/game"],
            &["__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1"],
        );
        let check = shader_cache(&roots, &games, &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert!(check
            .found
            .ends_with("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP is 1 (no limit)"));
        // an environment that cannot be read (another user's process) is unknown
        for pid in [3100, 3101, 3102] {
            fs::write(proc.join(format!("{pid}/environ")), "").unwrap();
        }
        let check = shader_cache(&roots, &games, &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert!(
            check.found.starts_with("unknown: the environment"),
            "{}",
            check.found
        );
    }

    #[test]
    fn mesa_and_nvidia_are_both_asked_on_a_machine_with_both() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let proc = tree.path().join("proc");
        // an Intel graphics next to the NVIDIA card, as in many laptops
        let intel = tree.path().join("sys/bus/pci/devices/0000:00:02.0");
        fs::create_dir_all(&intel).unwrap();
        fs::write(intel.join("class"), "0x030000\n").unwrap();
        fs::write(intel.join("vendor"), "0x8086\n").unwrap();
        process(
            &proc,
            2201,
            2200,
            &["C:\\Games\\WoW\\Wow.exe"],
            &["MESA_SHADER_CACHE_MAX_SIZE=1G"],
        );
        let check = shader_cache(&roots, &[], &Distribution::parse("ID=fedora\n"));
        assert_eq!(check.outcome, Outcome::Hint);
        assert!(
            check.found.ends_with(
                ": MESA_SHADER_CACHE_MAX_SIZE is 1G, no more than the default; \
                 __GL_SHADER_DISK_CACHE_SIZE is not set"
            ),
            "{}",
            check.found
        );
        assert_eq!(
            check.remedy.unwrap().copy.unwrap(),
            "sudo mkdir -p /etc/environment.d && printf \
             'MESA_SHADER_CACHE_MAX_SIZE=12G\\n__GL_SHADER_DISK_CACHE_SIZE=12000000000\\n' | sudo \
             tee /etc/environment.d/90-shader-cache.conf"
        );
        // Mesa's single-file cache, which Steam can choose for a game, knows no limit
        process(
            &proc,
            2201,
            2200,
            &["C:\\Games\\WoW\\Wow.exe"],
            &[
                "MESA_DISK_CACHE_SINGLE_FILE=1",
                "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1",
            ],
        );
        let check = shader_cache(&roots, &[], &Distribution::parse("ID=fedora\n"));
        assert_eq!(check.outcome, Outcome::Fine, "{}", check.found);
        assert!(
            check.found.contains(
                "MESA_DISK_CACHE_SINGLE_FILE is set (Mesa's single-file cache has no size limit)"
            ),
            "{}",
            check.found
        );
        // a program a game profile names, without Steam
        fs::remove_dir_all(proc.join("2200")).unwrap();
        let games = ["wow.exe".to_string()];
        let check = shader_cache(&roots, &games, &Distribution::parse("ID=fedora\n"));
        assert!(
            check
                .found
                .starts_with("in the running game wow.exe (pid 2201)"),
            "{}",
            check.found
        );
        // no graphics GameCore knows
        for slot in ["0000:00:02.0", "0000:0b:00.0"] {
            fs::write(
                tree.path()
                    .join(format!("sys/bus/pci/devices/{slot}/vendor")),
                "0x1234\n",
            )
            .unwrap();
        }
        let check = shader_cache(&roots, &games, &Distribution::parse("ID=fedora\n"));
        assert_eq!(check.outcome, Outcome::NotApplicable);
    }

    #[test]
    fn a_proton_that_keeps_a_cache_per_game_is_named_first() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let proc = tree.path().join("proc");
        let arch = Distribution::parse("ID=arch\n");
        // a Proton whose script knows the option, and one that does not
        let tools = tree.path().join("compatibilitytools.d");
        let cachyos = tools.join("Proton-CachyOS Latest");
        let valve = tools.join("Proton 10.0");
        for (dir, script) in [
            (
                &cachyos,
                "check_environment(\"PROTON_LOCAL_SHADER_CACHE\", \"localshadercache\")\n",
            ),
            (&valve, "g_session.init_session()\n"),
        ] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("proton"), script).unwrap();
        }
        let script = cachyos.join("proton").display().to_string();
        // Steam: the proton script runs below the reaper
        process(
            &proc,
            2201,
            2200,
            &["python3", &script, "waitforexitandrun", "game.exe"],
            &["SteamAppId=427520"],
        );
        let check = shader_cache(&roots, &[], &arch);
        assert_eq!(check.outcome, Outcome::Hint);
        assert!(
            check.found.ends_with("; Proton: Proton-CachyOS Latest"),
            "{}",
            check.found
        );
        let remedy = check.remedy.unwrap();
        assert!(
            remedy
                .text
                .starts_with("Proton-CachyOS Latest keeps a shader cache per game"),
            "{}",
            remedy.text
        );
        assert!(
            remedy
                .text
                .contains("Shader Pre-Caching (Settings, Downloads)"),
            "{}",
            remedy.text
        );
        assert_eq!(
            remedy.copy.unwrap(),
            "sudo mkdir -p /etc/environment.d && printf 'PROTON_LOCAL_SHADER_CACHE=1\\n' | sudo \
             tee /etc/environment.d/90-proton-shader-cache.conf"
        );
        // on NixOS a configuration line
        let check = shader_cache(&roots, &[], &Distribution::parse("ID=nixos\n"));
        assert_eq!(
            check.remedy.unwrap().copy.unwrap(),
            "environment.sessionVariables = {\n  PROTON_LOCAL_SHADER_CACHE = \"1\";\n};"
        );
        // asked for, and the game got its cache: fine
        process(
            &proc,
            2201,
            2200,
            &["python3", &script, "waitforexitandrun", "game.exe"],
            &[
                "PROTON_LOCAL_SHADER_CACHE=1",
                "__GL_SHADER_DISK_CACHE_SIZE=10737418240",
            ],
        );
        let check = shader_cache(&roots, &[], &arch);
        assert_eq!(check.outcome, Outcome::Fine, "{}", check.found);
        // umu and Faugus: no reaper, the Proton named in PROTONPATH, no word on Steam
        fs::remove_dir_all(proc.join("2200")).unwrap();
        process(
            &proc,
            2201,
            1,
            &["C:\\Games\\WoW\\Wow.exe"],
            &[
                &format!("PROTONPATH={}", cachyos.display()),
                "UMU_ID=umu-default",
            ],
        );
        let check = shader_cache(&roots, &["wow.exe".to_string()], &arch);
        let remedy = check.remedy.unwrap();
        assert!(
            remedy.text.contains("under umu and Faugus"),
            "{}",
            remedy.text
        );
        assert!(
            !remedy.text.contains("Pre-Caching (Settings"),
            "{}",
            remedy.text
        );
        assert!(remedy.copy.unwrap().contains("PROTON_LOCAL_SHADER_CACHE=1"));
        // official Proton knows no such option: Steam's Pre-Caching or the session's limit
        process(
            &proc,
            2201,
            1,
            &["C:\\Games\\WoW\\Wow.exe"],
            &[
                &format!("STEAM_COMPAT_TOOL_PATHS={}:/runtime", valve.display()),
                "SteamAppId=427520",
            ],
        );
        let check = shader_cache(&roots, &["wow.exe".to_string()], &arch);
        assert!(
            check.found.ends_with("; Proton: Proton 10.0"),
            "{}",
            check.found
        );
        let remedy = check.remedy.unwrap();
        assert!(
            remedy
                .text
                .starts_with("Turning on Steam's Shader Pre-Caching"),
            "{}",
            remedy.text
        );
        assert!(remedy
            .copy
            .unwrap()
            .contains("__GL_SHADER_DISK_CACHE_SIZE=12000000000"));
    }

    #[test]
    fn sizes_are_read_in_each_driver_s_notation() {
        assert_eq!(mesa_size("12G"), Some(12 << 30));
        assert_eq!(mesa_size("12"), Some(12 << 30));
        assert_eq!(mesa_size("512M"), Some(512 << 20));
        assert_eq!(mesa_size("1048576k"), Some(1 << 30));
        assert_eq!(mesa_size("big"), None);
        assert_eq!(nvidia_size("12000000000"), Some(12_000_000_000));
        assert_eq!(nvidia_size("1G"), None);
    }

    #[test]
    fn unwritten_data_matters_from_32_gib_on_and_bytes_count_as_set() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let distribution = Distribution::read(&roots);
        let vm = tree.path().join("proc/sys/vm");
        // 16 GiB: the defaults stay small
        fs::write(
            tree.path().join("proc/meminfo"),
            "MemTotal:       16314880 kB\n",
        )
        .unwrap();
        let check = dirty_writeback(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert!(
            check.found.starts_with("15.6 GiB of memory"),
            "{}",
            check.found
        );
        // 64 GiB with one of the two in bytes: still a hint, the other is named
        fs::write(
            tree.path().join("proc/meminfo"),
            "MemTotal:       65461412 kB\n",
        )
        .unwrap();
        fs::write(vm.join("dirty_bytes"), "268435456\n").unwrap();
        fs::write(vm.join("dirty_ratio"), "0\n").unwrap();
        let check = dirty_writeback(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::Hint);
        assert_eq!(
            check.found,
            "vm.dirty_bytes is 256 MiB, vm.dirty_background_ratio is 10 % (up to 6.2 GiB of \
             62.4 GiB); reads are not shielded on sda (BFQ scheduler)"
        );
        // writeback throttling on every disk: the ratios are fine
        let sda = tree.path().join("sys/block/sda/queue");
        fs::write(sda.join("scheduler"), "[mq-deadline] kyber bfq none\n").unwrap();
        fs::write(sda.join("wbt_lat_usec"), "2000\n").unwrap();
        let check = dirty_writeback(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert!(
            check
                .found
                .ends_with("; writeback throttling lets reads pass on every disk"),
            "{}",
            check.found
        );
        // throttling switched off, or a rotating disk with its 75 ms
        fs::write(sda.join("wbt_lat_usec"), "0\n").unwrap();
        assert!(dirty_writeback(&roots, &distribution)
            .found
            .ends_with("on sda (writeback throttling off)"));
        fs::write(sda.join("wbt_lat_usec"), "75000\n").unwrap();
        fs::write(sda.join("rotational"), "1\n").unwrap();
        assert!(dirty_writeback(&roots, &distribution)
            .found
            .ends_with("on sda (rotating disk)"));
        // no disk to read: unknown, never a hint
        fs::remove_dir_all(tree.path().join("sys/block")).unwrap();
        let check = dirty_writeback(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert!(check.found.starts_with("unknown: "), "{}", check.found);
        fs::write(vm.join("dirty_background_bytes"), "67108864\n").unwrap();
        fs::write(vm.join("dirty_background_ratio"), "0\n").unwrap();
        let check = dirty_writeback(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::Fine);
        assert_eq!(
            check.found,
            "vm.dirty_bytes is 256 MiB, vm.dirty_background_bytes is 64 MiB"
        );
    }

    #[test]
    fn zram_settings_are_only_about_swap_on_zram_and_name_what_differs() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let distribution = Distribution::read(&roots);
        let vm = tree.path().join("proc/sys/vm");
        let swaps = tree.path().join("proc/swaps");
        let header = "Filename\tType\tSize\tUsed\tPriority\n";
        // CachyOS's own swappiness of 100 is fine; only the other two are named
        fs::write(vm.join("swappiness"), "100\n").unwrap();
        let check = zram_tuning(&roots, &distribution);
        assert_eq!(
            check.found,
            "swap is on zram (/dev/zram0), but vm.page-cluster is 3, vm.watermark_boost_factor \
             is 15000"
        );
        assert_eq!(
            check.remedy.unwrap().copy.unwrap(),
            "printf 'vm.page-cluster = 0\\nvm.watermark_boost_factor = 0\\n' | sudo tee \
             /etc/sysctl.d/99-zram.conf && sudo sysctl --system"
        );
        // watermark_boost_factor alone is no hint: only Pop!_OS's choice
        fs::write(vm.join("page-cluster"), "0\n").unwrap();
        let check = zram_tuning(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::Fine, "{}", check.found);
        assert!(
            check.found.ends_with("vm.watermark_boost_factor is 15000"),
            "{}",
            check.found
        );
        // a swap partition next to zram: the values are not for it
        fs::write(
            &swaps,
            format!("{header}/dev/zram0 partition 8388604 0 100\n/dev/nvme0n1p3 partition 8388604 0 -2\n"),
        )
        .unwrap();
        let check = zram_tuning(&roots, &distribution);
        assert_eq!(check.outcome, Outcome::NotApplicable);
        assert!(
            check.found.contains("and on /dev/nvme0n1p3"),
            "{}",
            check.found
        );
        // only a disk, or no swap at all
        fs::write(&swaps, format!("{header}/swapfile file 8388604 0 -2\n")).unwrap();
        assert_eq!(
            zram_tuning(&roots, &distribution).found,
            "swap is not on zram (/swapfile)"
        );
        fs::write(&swaps, header).unwrap();
        assert_eq!(
            zram_tuning(&roots, &distribution).found,
            "no swap is in use"
        );
    }

    #[test]
    fn the_nmi_watchdog_is_information_never_a_hint() {
        let tree = copy_of("cachyos-hints");
        let roots = Roots::under(tree.path());
        let file = tree.path().join("proc/sys/kernel/nmi_watchdog");
        assert_eq!(nmi_watchdog(&roots).outcome, Outcome::Fine);
        fs::write(&file, "0\n").unwrap();
        assert_eq!(
            nmi_watchdog(&roots).found,
            "kernel.nmi_watchdog is 0: the hard lockup detector is off"
        );
        fs::remove_file(&file).unwrap();
        assert_eq!(nmi_watchdog(&roots).outcome, Outcome::NotApplicable);
        // listed last: the smallest effect of all the tips
        let ids: Vec<&str> = CATALOGUE.iter().map(|about| about.id).collect();
        let last = if cfg!(feature = "measure") {
            ids.len() - 3
        } else {
            ids.len() - 1
        };
        assert_eq!(ids[last], "nmi-watchdog");
    }
}
