//! What a sched_ext scheduler decides itself, so that nothing else may change it while the
//! scheduler runs (docs/sched-ext.md, "What a scheduler decides itself").
//!
//! A sched_ext scheduler places every task on a core and gives it its share of the CPU by its
//! own rules, from what the kernel tells it about the task and the machine. A setting that
//! changes what it reads changes its work:
//!
//! * the nice value reaches it as the task's weight (`p->scx.weight`, set from the nice value in
//!   `kernel/sched/ext/ext.c`; `SCHED_IDLE` as `WEIGHT_IDLEPRIO`), and every scheduler below
//!   reads that weight;
//! * a cgroup's weight and CPU quota reach a scheduler only through its cgroup callbacks
//!   (`ops.cgroup_set_weight`, `ops.cgroup_set_bandwidth`); without them they do nothing at
//!   all under sched_ext;
//! * a task's allowed cores (`cpus_ptr`) bind every scheduler: it may only place the task there;
//! * the ranking of the cores (`amd_pstate_prefcore_ranking`, which the X3D mode switches)
//!   is read by scx_utils to order the cores by capacity, which several schedulers use to choose
//!   where a task runs.
//!
//! GameCore does not write such a setting while a scheduler runs or is to run for the game -
//! the one its profile names, the one GameCore runs for another game, or one that runs without
//! GameCore: `nice`, `cpu_weight`, `pin_cores`, and the free settings of the kernel's
//! scheduler. `io_priority` stays: the I/O scheduler is no business of the CPU's. The X3D mode
//! is set before a scheduler starts and kept while one runs (`x3d_reason`).
//!
//! The other way round, a scheduler is not started while ananicy-cpp runs and its rules set what
//! that scheduler reads (`blocked_by`): ananicy-cpp sets them again whenever a process starts.
//!
//! The table follows the schedulers' sources (sched-ext/scx at 14797b1, `scheds/rust` and
//! `scheds/experimental`); a
//! scheduler that is not in it is taken to read everything: in doubt, locked.

use std::collections::BTreeMap;

use crate::tasks::{NICE, PIN_CORES};
use crate::weight::CPU_WEIGHT;

/// What one scheduler reads, each with the place in its source that shows it; None: not
/// found in its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reads {
    /// The task's weight, from its nice value (and `SCHED_IDLE`).
    pub weight: &'static str,
    /// cgroup callbacks: a cgroup's weight, quota or membership.
    pub cgroup: Option<&'static str>,
    /// The ranking of the cores (`cpu_capacity` of scx_utils).
    pub ranking: Option<&'static str>,
}

/// The schedulers of sched-ext/scx (`scheds/rust` at 14797b1).
/// The last five were removed from sched-ext/scx in November 2026 and are still offered by
/// scx_loader where they are installed; their sources are those of the commit before their
/// removal (scx_flash 2f26953f^, scx_beerland 488d8758^, scx_tickless 8e80d0ca^, scx_rustland
/// 0e63ecb1^, scx_forge 5c6d12c6^). The last six are the experimental ones scx_loader 1.1.5
/// offers (`scheds/experimental`, also at 14797b1): scx_flow and scx_mlfq in C, the other four
/// written in Rust on scx_rustsched, where a task's weight is its nice weight
/// (`rust/scx_rustsched/src/task.rs:181`, `weight()`, and `scale_inverse` at 338).
pub const SCHEDULERS: [(&str, Reads); 22] = [
    (
        "scx_bpfland",
        Reads {
            weight: "src/bpf/main.bpf.c:479 (task_weight, by static priority; SCHED_IDLE at 483)",
            cgroup: None,
            ranking: Some("src/main.rs:595"),
        },
    ),
    (
        "scx_cake",
        Reads {
            weight: "src/bpf/cake.bpf.c:947 (weights by static_prio, SCHED_IDLE at 1013)",
            cgroup: None,
            ranking: Some("src/core_performance.rs:11"),
        },
    ),
    (
        "scx_chaos",
        Reads {
            weight: "src/bpf/main.bpf.c:9 (scx_p2dq's, included)",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_cosmos",
        Reads {
            weight: "src/bpf/main.bpf.c:1119 (scale_by_task_weight)",
            cgroup: None,
            ranking: Some("src/main.rs:623"),
        },
    ),
    (
        "scx_eevdf",
        Reads {
            weight: "src/bpf/task.bpf.c:328",
            cgroup: Some("src/bpf/cgroup.bpf.c:1158"),
            ranking: Some("src/main.rs:282"),
        },
    ),
    (
        "scx_lavd",
        Reads {
            weight: "src/bpf/lat_cri.bpf.c:113",
            cgroup: Some(
                "src/bpf/main.bpf.c:3102 (cgroup_init, cgroup_move, cgroup_set_bandwidth)",
            ),
            ranking: Some("src/cpu_order.rs:197"),
        },
    ),
    (
        "scx_layered",
        Reads {
            weight: "src/bpf/main.bpf.c:135",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_mitosis",
        Reads {
            weight: "src/bpf/mitosis.bpf.c:1486",
            cgroup: Some("src/bpf/mitosis.bpf.c:2553 (cgroup_init, cgroup_move)"),
            ranking: None,
        },
    ),
    (
        "scx_p2dq",
        Reads {
            weight: "src/bpf/main.bpf.c:593 (scale_by_task_weight)",
            cgroup: None,
            ranking: Some("src/energy.rs:124"),
        },
    ),
    (
        "scx_pandemonium",
        Reads {
            weight: "src/bpf/main.bpf.c:1616",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_rusty",
        Reads {
            weight: "src/bpf/main.bpf.c:715",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_flash",
        Reads {
            weight: "src/bpf/main.bpf.c:321 (task_weight, with its cgroup's weight)",
            cgroup: Some("src/bpf/main.bpf.c:1304 (cgroup_init)"),
            ranking: None,
        },
    ),
    (
        "scx_beerland",
        Reads {
            weight: "src/bpf/main.bpf.c:222 (scale_by_task_weight_inverse)",
            cgroup: None,
            ranking: Some("src/main.rs:285"),
        },
    ),
    (
        "scx_tickless",
        Reads {
            weight: "src/bpf/main.bpf.c:194 (scale_by_task_weight_inverse)",
            cgroup: None,
            ranking: Some("src/main.rs:140"),
        },
    ),
    (
        "scx_rustland",
        Reads {
            weight: "src/main.rs:239 (scale_by_task_weight)",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_forge",
        Reads {
            weight: "src/bpf/main.bpf.c:667 (scale_by_task_weight_inverse)",
            cgroup: Some("src/bpf/main.bpf.c:1872 (cgroup_init)"),
            ranking: Some("src/main.rs:418"),
        },
    ),
    (
        "scx_flow",
        Reads {
            weight: "src/bpf/fair.bpf.h:37 (flow_task_weight, p->scx.weight)",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_mlfq",
        Reads {
            weight: "src/bpf/fair.bpf.h:44 (mlfq_task_weight, p->scx.weight)",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_rburst",
        Reads {
            weight: "bpf/src/main.rs:943 (task.weight())",
            cgroup: None,
            ranking: Some("bpf/src/main.rs:236 (packing by the kernel's priority of the CPUs)"),
        },
    ),
    (
        "scx_reevdf",
        Reads {
            weight: "bpf/src/main.rs:171 (effective_weight: the nice weight, or its cgroup share)",
            cgroup: Some(
                "bpf/src/main.rs:1188 (cgroup_init, cgroup_move, cgroup_set_weight, \
                 cgroup_set_bandwidth)",
            ),
            ranking: Some("src/main.rs:230 (the kernel's cpu_capacity, bpf/src/idle.rs:775)"),
        },
    ),
    (
        "scx_rlocal",
        Reads {
            weight: "bpf/src/main.rs:175 (task.scale_inverse)",
            cgroup: None,
            ranking: None,
        },
    ),
    (
        "scx_rvtime",
        Reads {
            weight: "bpf/src/main.rs:90 (task.scale_inverse)",
            cgroup: None,
            ranking: None,
        },
    ),
];

/// What `scheduler` reads, if it is in the table.
pub fn reads(scheduler: &str) -> Option<Reads> {
    SCHEDULERS
        .iter()
        .find(|(name, _)| *name == scheduler)
        .map(|(_, reads)| *reads)
}

/// Why `setting` is not written while `scheduler` runs: "not with scx_lavd: it decides this
/// itself (it reads the nice value as a task's weight)". None: the scheduler leaves it alone.
pub fn reason(scheduler: &str, setting: &str) -> Option<String> {
    let what = what(setting)?;
    Some(if reads(scheduler).is_some() {
        format!("not with {scheduler}: it decides this itself ({what})")
    } else {
        format!(
            "not with {scheduler}: its effect is not known, so it is locked in doubt (a \
             scheduler of its kind decides this itself: {what})"
        )
    })
}

/// The same for a scheduler GameCore did not start, which runs all the same (one started at
/// boot, or by hand): "scx_bpfland is running (not started by GameCore) and decides this
/// itself (…)".
pub fn reason_running(scheduler: &str, setting: &str) -> Option<String> {
    let what = what(setting)?;
    let doubt = if reads(scheduler).is_some() {
        ""
    } else {
        "; its effect is not known, so it is locked in doubt"
    };
    Some(format!(
        "{scheduler} is running (not started by GameCore) and decides this itself ({what}){doubt}"
    ))
}

/// What a scheduler does with `setting`. None: it leaves it alone.
fn what(setting: &str) -> Option<&'static str> {
    Some(match setting {
        NICE => "it reads the nice value as a task's weight",
        CPU_WEIGHT => "it shares the CPU out itself; a unit's weight reaches it only as it chooses",
        PIN_CORES => "it places the threads on the cores itself; pinning narrows its choice",
        name if free(name) => "this is a setting of the kernel's scheduler",
        _ => return None,
    })
}

/// Why the X3D mode is not switched while `scheduler` runs: the scheduler orders the cores by
/// the ranking the mode switches, as it finds it when it starts. So the mode is set before a
/// scheduler starts and kept as it is while one runs; a game that wants another mode then
/// does not get it, and at the end the scheduler goes first, the mode after it.
pub fn x3d_reason(scheduler: &str, started_by_gamecore: bool) -> String {
    let runs = if started_by_gamecore {
        format!("{scheduler} runs")
    } else {
        format!("{scheduler} runs (not started by GameCore)")
    };
    format!(
        "not while {runs}: the X3D mode is set before a scheduler starts and kept while it runs \
         (it orders the cores by the ranking the mode switches, as it finds it when it starts)"
    )
}

/// The scheduler of the kernel's name for it (`/sys/kernel/sched_ext/root/ops`: `lavd`): the
/// one of the table whose name it is, with what follows it (`lavd_1.0.4`), else `scx_<name>`.
pub fn of_ops(ops: &str) -> String {
    let ops = ops.trim();
    SCHEDULERS
        .iter()
        .map(|(name, _)| *name)
        .find(|name| {
            let short = name.trim_start_matches("scx_");
            ops == short || ops.starts_with(&format!("{short}_"))
        })
        .map_or_else(|| format!("scx_{ops}"), str::to_string)
}

/// Free settings that change the kernel's scheduler, or what a sched_ext scheduler reads:
/// locked like the settings above. Sysctls `kernel.sched_*` (`sched_autogroup_enabled`,
/// `sched_rt_runtime_us`, `sched_itmt_enabled` …) and `kernel.numa_balancing*`; below `/sys`
/// the scheduler's debug files, sched_ext's own, the CPUs and SMT being on or off (a scheduler
/// exits when CPUs come or go), the X3D mode, and the cgroup files of the CPU controller.
pub fn free(name: &str) -> bool {
    const SYSCTL: [&str; 2] = ["kernel.sched_", "kernel.numa_balancing"];
    const SYSFS: [&str; 4] = [
        "/sys/kernel/debug/sched/",
        "/sys/kernel/sched_ext/",
        "/sys/devices/system/cpu/smt/",
        "/sys/bus/platform/drivers/amd_x3d_vcache/",
    ];
    let sysctl = name.replace('/', ".");
    if SYSCTL.iter().any(|prefix| sysctl.starts_with(prefix)) {
        return true;
    }
    if SYSFS.iter().any(|prefix| name.starts_with(prefix)) {
        return true;
    }
    // /sys/devices/system/cpu/cpu3/online
    if let Some(rest) = name.strip_prefix("/sys/devices/system/cpu/cpu") {
        if let Some((number, file)) = rest.split_once('/') {
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) && file == "online"
            {
                return true;
            }
        }
    }
    // /sys/fs/cgroup/…/cpu.weight, cpu.max, cpu.idle, cpuset.cpus …
    if name.starts_with("/sys/fs/cgroup/") {
        let file = name.rsplit('/').next().unwrap_or_default();
        return file.starts_with("cpu.") || file.starts_with("cpuset.");
    }
    false
}

/// Why `scheduler` is not started while ananicy-cpp runs: what its rules set on this machine
/// (`sets`: ananicy-cpp's keys, each with an example "for wineserver (rule in …)") that the
/// scheduler reads. None: nothing it reads.
///
/// * `nice` and `sched` change the weight (`SCHED_IDLE` too), and a `sched` of `rr` or `fifo`
///   takes the task out of sched_ext altogether: every scheduler;
/// * `cgroup` moves a process into a cgroup with a CPU quota: the schedulers with cgroup
///   callbacks;
/// * `cpuset` narrows the allowed cores: every scheduler;
/// * `latency_nice` reaches no scheduler (the kernel has no such value; ananicy-cpp's call
///   fails there) and `ioclass` is the I/O scheduler's.
pub fn blocked_by(
    scheduler: &str,
    program: &str,
    sets: &BTreeMap<String, String>,
) -> Option<String> {
    let reads = reads(scheduler);
    let mut found = Vec::new();
    for (key, example) in sets {
        let what = match key.as_str() {
            "nice" | "sched" => match reads {
                Some(_) => "which it reads as a task's weight",
                None => "whose effect on it is not known",
            },
            "cgroup" => match reads {
                Some(Reads {
                    cgroup: Some(_), ..
                }) => "cgroups, which it reads",
                Some(_) => continue,
                None => "cgroups, whose effect on it is not known",
            },
            "cpuset" => "the allowed cores, which bind it",
            _ => continue,
        };
        found.push(format!("{key} {example}, {what}"));
    }
    if found.is_empty() {
        return None;
    }
    Some(format!(
        "{scheduler} is not started while {program} runs: {program} sets {} - turn {program} off \
         to use it (docs/ananicy.md)",
        found.join("; ")
    ))
}

/// The settings among `set` that `scheduler` locks, each with why.
pub fn locks<'a>(
    scheduler: &str,
    set: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    set.into_iter()
        .filter_map(|setting| Some((setting.to_string(), reason(scheduler, setting)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings of GameCore that a scheduler decides itself, in the order the window shows
    /// them. Every scheduler is bound by them: all read the weight and honour the allowed cores.
    const LOCKED: [&str; 3] = [NICE, CPU_WEIGHT, PIN_CORES];

    #[test]
    fn every_scheduler_locks_what_it_decides_itself_and_io_priority_stays() {
        for (name, _) in SCHEDULERS {
            for setting in LOCKED {
                let why = reason(name, setting).unwrap();
                assert!(
                    why.starts_with(&format!("not with {name}: it decides this itself")),
                    "{why}"
                );
            }
            assert_eq!(reason(name, crate::tasks::IO_PRIORITY), None);
        }
        let unknown = reason("scx_newcomer", NICE).unwrap();
        assert!(
            unknown.contains("its effect is not known, so it is locked in doubt"),
            "{unknown}"
        );
        // the X3D mode is no setting a scheduler decides: it is set before it starts
        assert_eq!(reason("scx_lavd", crate::knobs::X3D_MODE), None);
        assert!(x3d_reason("scx_lavd", true).starts_with("not while scx_lavd runs: the X3D mode"));
        assert!(x3d_reason("scx_lavd", false)
            .starts_with("not while scx_lavd runs (not started by GameCore)"));
        // one GameCore did not start
        assert_eq!(
            reason_running("scx_bpfland", NICE).unwrap(),
            "scx_bpfland is running (not started by GameCore) and decides this itself (it reads \
             the nice value as a task's weight)"
        );
        assert!(reason_running("scx_x", NICE)
            .unwrap()
            .ends_with("locked in doubt"));
        // the kernel's name of a scheduler
        assert_eq!(of_ops("lavd\n"), "scx_lavd");
        assert_eq!(of_ops("bpfland_1.0.9"), "scx_bpfland");
        assert_eq!(of_ops("simple"), "scx_simple");
        // the experimental ones of scx 1.1.5, Rust (`#[scx::scheduler(name = …)]`) and C
        assert_eq!(of_ops("rvtime"), "scx_rvtime");
        assert_eq!(of_ops("reevdf"), "scx_reevdf");
        assert_eq!(of_ops("flow"), "scx_flow");
        assert!(reads("scx_reevdf").unwrap().cgroup.is_some());
    }

    #[test]
    fn free_settings_of_the_scheduler_are_known_by_their_names() {
        for name in [
            "kernel.sched_autogroup_enabled",
            "kernel/sched_rt_runtime_us",
            "kernel.numa_balancing",
            "/sys/kernel/debug/sched/base_slice_ns",
            "/sys/devices/system/cpu/smt/control",
            "/sys/devices/system/cpu/cpu7/online",
            "/sys/fs/cgroup/user.slice/cpu.weight",
            "/sys/fs/cgroup/game.slice/cpuset.cpus",
            "/sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00/amd_x3d_mode",
        ] {
            assert!(free(name), "{name}");
        }
        for name in [
            "vm.compaction_proactiveness",
            "kernel.split_lock_mitigate",
            "/sys/kernel/mm/transparent_hugepage/enabled",
            "/sys/devices/system/cpu/cpufreq/boost",
            "/sys/fs/cgroup/user.slice/memory.high",
            "/sys/devices/system/cpu/cpu7/cpufreq/energy_performance_preference",
            "nix-daemon.service",
        ] {
            assert!(!free(name), "{name}");
        }
    }

    #[test]
    fn a_scheduler_is_blocked_by_what_ananicy_cpp_sets_that_it_reads() {
        let sets = |keys: &[&str]| -> BTreeMap<String, String> {
            keys.iter()
                .map(|key| {
                    (
                        key.to_string(),
                        "for wineserver (rule in /etc/ananicy.d/x.rules)".to_string(),
                    )
                })
                .collect()
        };
        // nothing a scheduler reads: none is blocked
        for (name, _) in SCHEDULERS {
            assert_eq!(
                blocked_by(name, "ananicy-cpp", &sets(&["ioclass", "latency_nice"])),
                None
            );
        }
        assert_eq!(
            blocked_by("scx_newcomer", "ananicy-cpp", &sets(&["ioclass"])),
            None
        );
        // nice: every one
        let why = blocked_by("scx_lavd", "ananicy-cpp", &sets(&["nice"])).unwrap();
        assert!(
            why.starts_with(
                "scx_lavd is not started while ananicy-cpp runs: ananicy-cpp sets nice for \
                 wineserver (rule in /etc/ananicy.d/x.rules), which it reads as a task's weight"
            ),
            "{why}"
        );
        assert!(
            why.ends_with("turn ananicy-cpp off to use it (docs/ananicy.md)"),
            "{why}"
        );
        // cgroups: only the schedulers with cgroup callbacks
        assert!(blocked_by("scx_lavd", "ananicy-cpp", &sets(&["cgroup"])).is_some());
        assert!(blocked_by("scx_mitosis", "ananicy-cpp", &sets(&["cgroup"])).is_some());
        assert_eq!(
            blocked_by("scx_bpfland", "ananicy-cpp", &sets(&["cgroup"])),
            None
        );
        // a scheduler not in the table: in doubt
        let doubt = blocked_by("scx_newcomer", "ananicy-cpp", &sets(&["cgroup"])).unwrap();
        assert!(doubt.contains("whose effect on it is not known"), "{doubt}");
        // cores: every one
        assert!(blocked_by("scx_bpfland", "ananicy-cpp", &sets(&["cpuset"])).is_some());
    }
}
