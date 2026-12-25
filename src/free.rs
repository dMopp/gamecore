//! Free settings: any file below `/sys`, any sysctl and any systemd unit, named in a profile of
//! the declarative configuration together with the value it is to have while the game runs
//! (docs/free-settings.md, and docs/quiet.md for the units).
//!
//! A free setting is known by its name alone: a sysfs file by its absolute path
//! (`/sys/kernel/mm/transparent_hugepage/enabled`), a sysctl by its dotted name
//! (`vm.compaction_proactiveness`), a unit by its name with its type (`nix-daemon.service`).
//! The names of the built-in settings hold neither a slash nor a dot, so they never mix, and
//! the knob of a free setting can be made from its name - also for a value a previous run of
//! the daemon left behind and the configuration no longer names.
//!
//! They exist in the declarative file only. Whoever may write that file is root already; the
//! socket and the daemon's own file are open to a group of users, and through them a free
//! setting would let that group write any file below `/sys` and `/proc/sys` as root, or stop
//! any service.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::hardware::Roots;
use crate::knobs::Knob;

/// The kinds of free setting, by the table a profile names them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A file below `/sys`, by its absolute path.
    Sysfs,
    /// A sysctl, by its name as `sysctl` and `sysctl.conf` write it.
    Sysctl,
    /// A systemd unit of the system manager that is frozen or stopped while the game runs.
    Unit,
}

impl Kind {
    /// Every kind, in the order the tables are written.
    pub const ALL: [Kind; 3] = [Kind::Sysfs, Kind::Sysctl, Kind::Unit];

    /// The key of the table in a profile, and of the object in the protocol.
    pub fn table(self) -> &'static str {
        match self {
            Kind::Sysfs => "sysfs",
            Kind::Sysctl => "sysctl",
            Kind::Unit => "units",
        }
    }

    /// The kind of a setting name, if it is the name of a free setting: a sysfs path begins
    /// with a slash, a unit ends in the type of a unit GameCore pauses (`.service`, `.scope`,
    /// `.slice`; no sysctl ends like that), a sysctl name holds a dot. Says nothing about
    /// whether the name is valid.
    pub fn of(name: &str) -> Option<Kind> {
        if name.starts_with('/') {
            Some(Kind::Sysfs)
        } else if crate::units::has_unit_type(name) {
            Some(Kind::Unit)
        } else if name.contains('.') {
            Some(Kind::Sysctl)
        } else {
            None
        }
    }
}

/// Free settings split by kind, as the protocol shows them: `{"sysfs": {...}, "sysctl": {...}}`,
/// each object only where it has an entry. `shown` gives the JSON of a value.
pub fn by_kind<V>(
    settings: &std::collections::BTreeMap<String, V>,
    shown: impl Fn(&V) -> serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    let mut tables = serde_json::Map::new();
    for (name, value) in settings {
        let Some(kind) = Kind::of(name) else { continue };
        let table = tables
            .entry(kind.table())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let Some(table) = table.as_object_mut() {
            table.insert(name.clone(), shown(value));
        }
    }
    tables
}

/// The value that switches an inherited free setting off for one profile: the setting is left
/// as it is for the games of that profile, as `x3d_mode = "keep"` does for the X3D mode.
pub const KEEP: &str = "keep";

/// Files the built-in settings write. A free setting for one of them would fight the built-in
/// one over the value to restore; the profile is to use the built-in setting instead.
const BUILT_IN_FILES: [(&str, &str); 2] = [
    ("amd_x3d_mode", "x3d_mode"),
    ("scaling_governor", "power_profile"),
];
const BUILT_IN_SYSCTLS: [(&str, &str); 1] = [("kernel.split_lock_mitigate", "disable_split_lock")];

fn built_in_file(path: &Path) -> Option<&'static str> {
    let file = path.file_name()?.to_str()?;
    BUILT_IN_FILES
        .iter()
        .find(|(name, _)| *name == file)
        .map(|(_, setting)| *setting)
}

/// Check the key of a `sysfs` table: an absolute path below `/sys`, written plainly (no `.` or
/// `..`, no empty part, no slash at the end). Symbolic links are looked at where the file is
/// opened (`FreeKnob`), because they depend on the machine.
pub fn sysfs_path(key: &str) -> Result<String, String> {
    let wrong = |why: &str| Err(format!("sysfs \"{key}\": {why}"));
    if key.chars().any(char::is_control) {
        return wrong("the path holds a control character");
    }
    let Some(rest) = key.strip_prefix("/sys/") else {
        return wrong(
            "must be an absolute path below /sys, e.g. /sys/kernel/mm/transparent_hugepage/enabled",
        );
    };
    if rest.is_empty() || rest.ends_with('/') {
        return wrong("must name a file, not a directory");
    }
    if rest
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return wrong("must be written plainly: no '.', '..' or '//' in the path");
    }
    if let Some(setting) = built_in_file(Path::new(key)) {
        return wrong(&format!(
            "this file belongs to the built-in setting '{setting}'; use that instead"
        ));
    }
    Ok(key.to_string())
}

/// Check the key of a `sysctl` table: a name as `sysctl` writes it, with dots between the
/// parts (`vm.compaction_proactiveness`). In a part, `/` stands for a dot of the file name, as
/// with `sysctl` (`net.ipv4.conf.eth0/100.forwarding` for the interface `eth0.100`).
pub fn sysctl_name(key: &str) -> Result<String, String> {
    let wrong = |why: &str| Err(format!("sysctl \"{key}\": {why}"));
    if key.starts_with('/') {
        return wrong("write the name as sysctl does (vm.compaction_proactiveness), not a path");
    }
    if crate::units::has_unit_type(key) {
        return wrong("this is the name of a systemd unit; units go into the table `units`");
    }
    let parts: Vec<&str> = key.split('.').collect();
    if parts.len() < 2 {
        return wrong("must have at least two parts, e.g. vm.compaction_proactiveness");
    }
    for part in &parts {
        let file = part.replace('/', ".");
        if part.is_empty() || file == "." || file == ".." {
            return wrong("has an empty part, or one that is '.' or '..'");
        }
        if part.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return wrong("holds white space or a control character");
        }
    }
    if let Some((_, setting)) = BUILT_IN_SYSCTLS.iter().find(|(name, _)| *name == key) {
        return wrong(&format!(
            "this sysctl belongs to the built-in setting '{setting}'; use that instead"
        ));
    }
    Ok(key.to_string())
}

/// The key of a table of `kind`, checked.
pub fn name(kind: Kind, key: &str) -> Result<String, String> {
    match kind {
        Kind::Sysfs => sysfs_path(key),
        Kind::Sysctl => sysctl_name(key),
        Kind::Unit => crate::units::unit_name(key),
    }
}

/// A value as a profile writes it, in the form it is compared in: runs of white space become
/// one space, as [`shown`] reads a file. `keep` is None. The error says why there is no value.
pub fn value(text: &str) -> Result<Option<String>, String> {
    let value = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return Err("the value is empty; to leave the setting alone write \"keep\"".to_string());
    }
    Ok((value != KEEP).then_some(value))
}

/// The value of a free setting of `kind`, as [`value`] takes it; a unit takes only what it
/// can be while the game runs (`frozen`, `stopped`) or `keep`.
pub fn value_of(kind: Kind, text: &str) -> Result<Option<String>, String> {
    let value = value(text)?;
    if kind == Kind::Unit {
        if let Some(value) = &value {
            crate::units::check_value(value)?;
        }
    }
    Ok(value)
}

/// What a file holds, as a setting's value: a file that offers a choice and marks the one in
/// use (`always [madvise] never`) has that one as its value; any other is taken as it is, with
/// runs of white space as one space (`4\t4\t1\t7` is `4 4 1 7`).
pub fn shown(text: &str) -> String {
    match choices(text) {
        Some((current, _)) => current,
        None => text.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// A file that offers a choice: its words, exactly one of them in brackets. Returns the word in
/// use and all words. None for any other content.
pub fn choices(text: &str) -> Option<(String, Vec<String>)> {
    let mut current = None;
    let mut all = Vec::new();
    for word in text.split_whitespace() {
        match word.strip_prefix('[').and_then(|w| w.strip_suffix(']')) {
            Some(inner) if !inner.is_empty() && !inner.contains(['[', ']']) => {
                if current.replace(inner.to_string()).is_some() {
                    return None;
                }
                all.push(inner.to_string());
            }
            _ if word.contains(['[', ']']) => return None,
            _ => all.push(word.to_string()),
        }
    }
    current.map(|current| (current, all))
}

/// A source of what GameCore says about a setting.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Source {
    pub title: String,
    pub url: String,
}

/// What GameCore knows about one free setting it has a text for (`free/known.toml`).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct Known {
    name: String,
    about: String,
    sources: Vec<Source>,
}

#[derive(serde::Deserialize)]
struct Catalogue {
    setting: Vec<Known>,
}

fn known() -> &'static [Known] {
    static KNOWN: std::sync::OnceLock<Vec<Known>> = std::sync::OnceLock::new();
    KNOWN.get_or_init(|| {
        let catalogue: Catalogue =
            toml::from_str(include_str!("free/known.toml")).expect("free/known.toml is valid");
        catalogue
            .setting
            .into_iter()
            .map(|mut known| {
                known.about = known.about.split_whitespace().collect::<Vec<_>>().join(" ");
                known
            })
            .collect()
    })
}

/// Where docs.kernel.org describes sysctls: per page, the section of each word
/// (`free/kernel-docs.tsv`, made by scripts/kernel-sysctl-docs.py).
fn kernel_docs() -> &'static std::collections::BTreeMap<(&'static str, &'static str), &'static str>
{
    static INDEX: std::sync::OnceLock<
        std::collections::BTreeMap<(&'static str, &'static str), &'static str>,
    > = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        include_str!("free/kernel-docs.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut parts = line.split('\t');
                Some(((parts.next()?, parts.next()?), parts.next()?))
            })
            .collect()
    })
}

/// The pages of docs.kernel.org a sysctl may be described on, most likely first.
fn docs_pages(name: &str) -> &'static [&'static str] {
    let first = name.split('.').next().unwrap_or_default();
    let second = name.split('.').nth(1).unwrap_or_default();
    match (first, second) {
        ("vm", _) => &["admin-guide/sysctl/vm"],
        ("kernel", _) => &["admin-guide/sysctl/kernel"],
        ("fs", _) => &["admin-guide/sysctl/fs"],
        ("abi", _) => &["admin-guide/sysctl/abi"],
        ("user", _) => &["admin-guide/sysctl/user"],
        ("net", "ipv4" | "ipv6") => &["networking/ip-sysctl", "admin-guide/sysctl/net"],
        ("net", _) => &["admin-guide/sysctl/net", "networking/ip-sysctl"],
        _ => &["admin-guide/sysctl/index"],
    }
}

/// The link to the kernel documentation of a sysctl: to its section where one of the pages has
/// it, else to the page it belongs on. None for a sysfs file.
pub fn kernel_docs_link(name: &str) -> Option<String> {
    if Kind::of(name) != Some(Kind::Sysctl) {
        return None;
    }
    let word = name.rsplit('.').next()?.replace('/', ".");
    let pages = docs_pages(name);
    let found = pages.iter().find_map(|page| {
        let section = kernel_docs().get(&(*page, word.as_str()))?;
        Some(format!("https://docs.kernel.org/{page}.html#{section}"))
    });
    Some(found.unwrap_or_else(|| format!("https://docs.kernel.org/{}.html", pages[0])))
}

/// What is said about a free setting, wherever it is shown.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Explanation {
    /// GameCore's own sentence, for the settings it knows; None for any other.
    pub about: Option<String>,
    /// Where `about` comes from.
    pub sources: Vec<Source>,
    /// The kernel documentation of a sysctl; None for a sysfs file.
    pub docs: Option<String>,
}

/// What GameCore knows about a free setting by its name.
pub fn explain(name: &str) -> Explanation {
    let known = known().iter().find(|known| known.name == name);
    Explanation {
        about: known.map(|known| known.about.clone()),
        sources: known.map(|known| known.sources.clone()).unwrap_or_default(),
        docs: kernel_docs_link(name),
    }
}

/// The knob of one free setting.
pub struct FreeKnob {
    /// The file as the name points to it, below `root`.
    path: PathBuf,
    /// `/sys` or `/proc/sys` (or the same below a test tree): the file must stay below it.
    root: PathBuf,
    /// The root as the name spells it, for messages.
    shown_root: &'static str,
    /// A sysctl that belongs to a namespace (`net.*` to the network namespace): `/proc` and
    /// the namespace, so that a write that would not reach the system is refused.
    namespace: Option<(PathBuf, &'static str)>,
    /// What the kernel answered when the service tried the sysctl with a write of no bytes
    /// ([`kernel_refuses`]): None until it was tried, which happens once per knob.
    tried: Option<Option<String>>,
}

/// Sysctls that exist once per namespace rather than once per system, by the start of their
/// name, with the namespace (as `/proc/<pid>/ns/` calls it) and the option of the service unit
/// that gives it a namespace of its own.
const NAMESPACED: [(&str, &str, &str); 3] = [
    ("net.", "net", "PrivateNetwork="),
    ("kernel.hostname", "uts", "ProtectHostname="),
    ("kernel.domainname", "uts", "ProtectHostname="),
];

/// The option of the service unit that keeps a sysctl from reaching the system, for one that
/// belongs to a namespace (`net.*`: `PrivateNetwork=`).
pub fn namespaced(name: &str) -> Option<&'static str> {
    let kind = Kind::of(name)?;
    let found = NAMESPACED
        .iter()
        .find(|(start, _, _)| name.starts_with(start));
    (kind == Kind::Sysctl).then_some(found?.2)
}

/// Why a sysctl of namespace `ns` would not reach the system: the daemon runs in a namespace
/// other than the first process's. None where it is the same, or where that cannot be told
/// (a write then shows what it does).
fn other_namespace(proc: &Path, ns: &str) -> Option<String> {
    let own = fs::read_link(proc.join("self/ns").join(ns)).ok()?;
    let system = fs::read_link(proc.join("1/ns").join(ns)).ok()?;
    let option = NAMESPACED
        .iter()
        .find(|(_, n, _)| *n == ns)
        .map_or("", |(_, _, o)| *o);
    (own != system).then(|| {
        format!(
            "not available here: GameCore runs in a {ns} namespace of its own ({option} of the \
             service), where this sysctl would not change the system's value"
        )
    })
}

/// Sysctls whose handler in the kernel asks for a capability before it takes a write, with
/// that capability and where the kernel asks (Linux 7.3.6). Root alone is not enough for them,
/// and the service keeps only the capabilities of [`SERVICE_CAPABILITIES`].
///
/// Found by the handlers of `struct ctl_table` that call `capable()` or one of its kin
/// (`grep` for `int write` handlers with `capable(` in their body), and the tables that use
/// them. Sysctls of `net.*` are left out: the service has a network namespace of its own,
/// which [`NAMESPACED`] covers already.
const CAPABLE: [(&str, &str, &str); 15] = [
    (
        "kernel.apparmor_display_secid_mode",
        "CAP_MAC_ADMIN",
        "security/apparmor/lsm.c:2443",
    ),
    (
        "kernel.apparmor_restrict_unprivileged_unconfined",
        "CAP_MAC_ADMIN",
        "security/apparmor/lsm.c:2443",
    ),
    (
        "kernel.bpf_stats_enabled",
        "CAP_SYS_ADMIN",
        "kernel/bpf/syscall.c:6719",
    ),
    (
        "kernel.dmesg_restrict",
        "CAP_SYS_ADMIN",
        "kernel/printk/sysctl.c:16",
    ),
    (
        "kernel.kptr_restrict",
        "CAP_SYS_ADMIN",
        "kernel/printk/sysctl.c:16",
    ),
    (
        "kernel.ns_last_pid",
        "CAP_CHECKPOINT_RESTORE",
        "kernel/pid_namespace.c:294",
    ),
    (
        "kernel.numa_balancing",
        "CAP_SYS_ADMIN",
        "kernel/sched/core.c:4687",
    ),
    (
        "kernel.sched_energy_aware",
        "CAP_SYS_ADMIN",
        "kernel/sched/topology.c:280",
    ),
    (
        "kernel.sched_schedstats",
        "CAP_SYS_ADMIN",
        "kernel/sched/core.c:4756",
    ),
    ("kernel.tainted", "CAP_SYS_ADMIN", "kernel/panic.c:103"),
    (
        "kernel.task_delayacct",
        "CAP_SYS_ADMIN",
        "kernel/delayacct.c:65",
    ),
    (
        "kernel.unprivileged_bpf_disabled",
        "CAP_SYS_ADMIN",
        "kernel/bpf/syscall.c:6747",
    ),
    (
        "kernel.unprivileged_userns_apparmor_policy",
        "CAP_MAC_ADMIN",
        "security/apparmor/lsm.c:2443",
    ),
    (
        "kernel.yama.ptrace_scope",
        "CAP_SYS_PTRACE",
        "security/yama/yama_lsm.c:437",
    ),
    (
        "vm.mmap_min_addr",
        "CAP_SYS_RAWIO",
        "security/min_addr.c:35",
    ),
];

/// The capabilities the service keeps (`CapabilityBoundingSet=` of `data/gamecore.service`
/// and of the NixOS module).
pub const SERVICE_CAPABILITIES: [&str; 3] =
    ["CAP_DAC_READ_SEARCH", "CAP_SYS_PTRACE", "CAP_SYS_NICE"];

/// The capability the kernel asks for before it takes a write of the sysctl `name`, where
/// GameCore knows one ([`CAPABLE`]).
pub fn capability(name: &str) -> Option<&'static str> {
    (Kind::of(name)? == Kind::Sysctl).then_some(())?;
    let name = sysctl_name(name).ok()?;
    CAPABLE
        .iter()
        .find(|(known, _, _)| *known == name)
        .map(|(_, capability, _)| *capability)
}

/// Why the service could not write the sysctl `name` for want of a capability.
fn without_capability(capability: &str) -> String {
    format!("not available here: needs {capability}, which the service does not have")
}

/// Why the service as it is packaged cannot write `name`, for `gamecore check` and
/// `gamecore hardware`, which run outside the service and cannot try: a sysctl whose handler
/// asks for a capability the service does not keep.
pub fn packaged_without(name: &str) -> Option<String> {
    let capability = capability(name)?;
    (!SERVICE_CAPABILITIES.contains(&capability)).then(|| without_capability(capability))
}

/// Does the kernel take a write of the sysctl at `path` from this process? A write of no
/// bytes asks without changing anything: procfs hands it to the sysctl's handler as any write
/// (`proc_sys_call_handler` in fs/proc/proc_sysctl.c has no shortcut for it, nor `vfs_write`),
/// the handlers that want a capability ask for it first (`if (write && !capable(...))`), and
/// the parsers (`proc_dointvec` and its kin) take nothing from an empty buffer. No value is
/// read and written back, so nothing that changes the value meanwhile is undone.
///
/// Only a file that can be read is tried: a sysctl that can only be written (`drop_caches`,
/// `compact_memory`) is an action rather than a setting, and its handler acts on any write.
/// Some handlers of settings act on any write as well, after the value is parsed
/// (`vm.compaction_proactiveness` wakes kcompactd when it is not 0, mm/compaction.c:2984), so
/// each sysctl is tried once per knob, not every time it is asked about.
fn kernel_refuses(path: &Path, name: &str) -> Option<String> {
    use std::os::unix::io::AsRawFd;
    let mode = fs::metadata(path).ok()?.permissions().mode();
    if mode & 0o400 == 0 {
        return None;
    }
    let file = OpenOptions::new().write(true).open(path).ok()?;
    // SAFETY: a write of no bytes from a valid pointer to an open file.
    let written = unsafe { libc::write(file.as_raw_fd(), [0u8; 1].as_ptr().cast(), 0) };
    if written >= 0 {
        return None;
    }
    refused_write(&io::Error::last_os_error(), name)
}

/// What a refused write of the sysctl `name` says: a kernel that answers EPERM to root wants
/// a capability. Any other error is left to the write itself.
fn refused_write(error: &io::Error, name: &str) -> Option<String> {
    (error.raw_os_error() == Some(libc::EPERM)).then(|| match capability(name) {
        Some(capability) => without_capability(capability),
        None => "not available here: the kernel does not let GameCore write it (it asks for \
                 a capability the service does not have)"
            .to_string(),
    })
}

/// The knob of a free setting by its name, below the trees of `roots`. None: the name is no
/// valid name of a free setting.
pub fn knob_under(name: &str, roots: &Roots) -> Option<FreeKnob> {
    match Kind::of(name)? {
        Kind::Unit => None,
        Kind::Sysfs => {
            let rest = sysfs_path(name).ok()?;
            let rest = rest.strip_prefix("/sys/")?;
            Some(FreeKnob {
                path: roots.sys.join(rest),
                root: roots.sys.clone(),
                shown_root: "/sys",
                namespace: None,
                tried: None,
            })
        }
        Kind::Sysctl => {
            let name = sysctl_name(name).ok()?;
            let root = roots.proc.join("sys");
            let path = name
                .split('.')
                .fold(root.clone(), |path, part| path.join(part.replace('/', ".")));
            let namespace = NAMESPACED
                .iter()
                .find(|(start, _, _)| name.starts_with(start))
                .map(|(_, ns, _)| (roots.proc.clone(), *ns));
            Some(FreeKnob {
                path,
                root,
                shown_root: "/proc/sys",
                namespace,
                tried: None,
            })
        }
    }
}

/// The name of the file the free setting `name` leads to below the trees of `roots`, once
/// symbolic links are followed (`/sys/block/sda/queue/scheduler` leads to
/// `/sys/devices/.../block/sda/queue/scheduler`). None where it leads to no file.
pub fn file_name(name: &str, roots: &Roots) -> Option<String> {
    let mut knob = knob_under(name, roots)?;
    knob.same_file()
}

/// The knob of a free setting on this machine.
pub fn knob(name: &str) -> Option<Box<dyn Knob>> {
    if Kind::of(name) == Some(Kind::Unit) {
        return crate::units::UnitKnob::new(name).map(|knob| Box::new(knob) as Box<dyn Knob>);
    }
    knob_under(name, &Roots::system()).map(|knob| Box::new(knob) as Box<dyn Knob>)
}

/// Is this process root? The service is; `gamecore check` and `run --dry-run` need not be.
pub fn as_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// Is the file system `path` is on mounted read-only? False where that cannot be told.
fn read_only_mount(path: &[u8]) -> bool {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated, `stats` is written by the call before it is read.
    unsafe {
        libc::statvfs(path.as_ptr().cast(), stats.as_mut_ptr()) == 0
            && stats.assume_init().f_flag & libc::ST_RDONLY != 0
    }
}

/// Why a file may not be written although it is there.
///
/// GameCore writes as root. Run by another user (`gamecore check`, `run --dry-run`), it asks
/// what root may do instead of what the user may: sysfs and procfs refuse a write to a file
/// without any write bit even to root, and nothing is written on a read-only mount; root may
/// write any other file. What the sandbox of the service allows shows only when it runs.
fn not_writable(path: &Path) -> Option<String> {
    let mode = fs::metadata(path).ok()?.permissions().mode();
    if mode & 0o222 == 0 {
        return Some("not available here: the file cannot be written at all".to_string());
    }
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    bytes.push(0);
    if !as_root() {
        return read_only_mount(&bytes).then(|| {
            "not available here: the file is on a read-only mount, where not even root can \
             write it"
                .to_string()
        });
    }
    // SAFETY: `bytes` is a NUL-terminated string that lives until the call returns.
    if unsafe { libc::access(bytes.as_ptr().cast(), libc::W_OK) } == 0 {
        return None;
    }
    let error = io::Error::last_os_error();
    Some(match error.raw_os_error() {
        Some(libc::EROFS) => "not available here: the file is read-only for GameCore (a \
                              read-only mount, or the sandbox of the service)"
            .to_string(),
        _ => format!("not available here: the file is not writable for GameCore: {error}"),
    })
}

impl FreeKnob {
    /// The file the name leads to. It must exist, be a file and stay below the root once
    /// symbolic links are followed; it must not be one of the built-in settings' files.
    fn resolve(&self) -> Result<PathBuf, String> {
        let real = fs::canonicalize(&self.path)
            .map_err(|error| format!("{}: {error}", self.path.display()))?;
        let root = fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        let inside = real
            .strip_prefix(&root)
            .is_ok_and(|rest| rest.components().all(|c| matches!(c, Component::Normal(_))));
        if !inside {
            return Err(format!(
                "refused: it leads outside {} (to {})",
                self.shown_root,
                real.display()
            ));
        }
        if let Some(setting) = built_in_file(&real) {
            return Err(format!(
                "refused: it leads to the file of the built-in setting '{setting}'"
            ));
        }
        if !real.is_file() {
            return Err("refused: it is no file".to_string());
        }
        Ok(real)
    }

    /// Why the setting cannot be used here, in words; None where it can. What only shows
    /// inside the service - its namespaces, its capabilities - is left to [`Knob::unavailable`].
    pub fn trouble(&mut self) -> Option<String> {
        if fs::symlink_metadata(&self.path).is_err() {
            return Some("there is no such file here".to_string());
        }
        match self.resolve() {
            Err(error) => Some(error),
            Ok(path) => not_writable(&path),
        }
    }

    /// Why the file at `path`, which is there and below its root, cannot be written by the
    /// service: no write permission, a namespace of its own, a capability the kernel asks for.
    fn hindrance(&mut self, path: &Path) -> Option<String> {
        if let Some(why) = not_writable(path) {
            return Some(why);
        }
        if let Some(why) = self
            .namespace
            .as_ref()
            .and_then(|(proc, ns)| other_namespace(proc, ns))
        {
            return Some(why);
        }
        // the kernel's own checks matter for root alone: nobody else gets that far. Tried
        // once: the answer does not change while the service runs, and a handler that acts
        // on any write should act no more often than a write of the value would make it.
        if self.shown_root == "/proc/sys" && as_root() {
            if self.tried.is_none() {
                self.tried = Some(kernel_refuses(path, &self.name()));
            }
            return self.tried.clone().flatten();
        }
        None
    }

    /// The name of this setting, as a profile writes it.
    fn name(&self) -> String {
        self.name_of(&self.path, &self.root).unwrap_or_default()
    }

    /// The name of the file at `path` below `root` (both as the machine has them), in the
    /// spelling of this kind of setting.
    fn name_of(&self, path: &Path, root: &Path) -> Option<String> {
        let rest = path.strip_prefix(root).ok()?;
        let parts: Vec<String> = rest
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        Some(if self.shown_root == "/proc/sys" {
            parts
                .iter()
                .map(|part| part.replace('.', "/"))
                .collect::<Vec<_>>()
                .join(".")
        } else {
            format!("{}/{}", self.shown_root, parts.join("/"))
        })
    }
}

impl Knob for FreeKnob {
    fn read(&mut self) -> Option<String> {
        let path = self.resolve().ok()?;
        fs::read_to_string(path).ok().map(|text| shown(&text))
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        let path = self.resolve().map_err(io::Error::other)?;
        // never create a file: a free setting changes what is there (truncating is what any
        // write does; sysfs and procfs ignore it)
        let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
        file.write_all(value.as_bytes())
    }

    /// The kernel writes some values its own way: a switch of a module set to `1` reads `Y`.
    fn rewords(&self) -> bool {
        true
    }

    /// A file that offers a choice takes only its words, and one that cannot be written here
    /// is not available. The value is looked at first: a wrong one is wrong wherever
    /// GameCore runs, and `gamecore check` is to say so also when run by a user.
    fn offers(&mut self, value: &str) -> Result<(), String> {
        let path = self.resolve()?;
        match fs::read_to_string(&path) {
            Ok(text) => {
                if let Some((_, all)) = choices(&text) {
                    if !all.iter().any(|word| word == value) {
                        return Err(format!("the file offers only {}", all.join(", ")));
                    }
                }
            }
            // a user may lack the right to read what root can
            Err(_) if !as_root() => {}
            Err(error) => return Err(error.to_string()),
        }
        match self.hindrance(&path) {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    fn unavailable(&mut self) -> Option<String> {
        if let Some(trouble) = self.trouble() {
            return Some(trouble);
        }
        self.hindrance(&self.resolve().ok()?)
    }

    /// The name of the file the name leads to once symbolic links are followed: below `/sys`
    /// many paths lead to one file (`/sys/block/sda/...` and `/sys/class/block/sda/...` to
    /// `/sys/devices/.../sda/...`).
    fn same_file(&mut self) -> Option<String> {
        let real = self.resolve().ok()?;
        let root = fs::canonicalize(&self.root).ok()?;
        self.name_of(&real, &root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn a_name_tells_its_kind_and_built_in_names_are_none() {
        assert_eq!(Kind::of("/sys/kernel/mm/ksm/run"), Some(Kind::Sysfs));
        assert_eq!(Kind::of("vm.swappiness"), Some(Kind::Sysctl));
        assert_eq!(Kind::of("nix-daemon.service"), Some(Kind::Unit));
        assert_eq!(Kind::of("btrfs-scrub@-.service"), Some(Kind::Unit));
        assert_eq!(Kind::of("builds.slice"), Some(Kind::Unit));
        // a sysctl that only holds the word is still one
        assert_eq!(
            Kind::of("net.ipv4.conf.slice0.forwarding"),
            Some(Kind::Sysctl)
        );
        for built_in in ["x3d_mode", "split_lock_mitigate", "power_profile"] {
            assert_eq!(Kind::of(built_in), None, "{built_in}");
        }
    }

    #[test]
    fn a_sysfs_path_is_absolute_below_sys_and_written_plainly() {
        let ok = "/sys/kernel/mm/transparent_hugepage/enabled";
        assert_eq!(sysfs_path(ok).unwrap(), ok);
        assert!(sysfs_path("/sys/block/nvme0n1/queue/scheduler").is_ok());
        for wrong in [
            "kernel/mm/transparent_hugepage/enabled",
            "/proc/sys/vm/swappiness",
            "/sysfoo/x",
            "/sys/",
            "/sys",
            "/sys/kernel/",
            "/sys/kernel/../../etc/shadow",
            "/sys/kernel/./mm",
            "/sys/kernel//mm",
            "/sys/kernel/mm\n",
            "/etc/passwd",
        ] {
            let error = sysfs_path(wrong).unwrap_err();
            assert!(error.starts_with("sysfs \""), "{wrong}: {error}");
        }
        let x3d = sysfs_path("/sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00/amd_x3d_mode")
            .unwrap_err();
        assert!(x3d.contains("'x3d_mode'"), "{x3d}");
        let governor =
            sysfs_path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").unwrap_err();
        assert!(governor.contains("'power_profile'"), "{governor}");
    }

    #[test]
    fn a_sysctl_is_named_as_sysctl_names_it() {
        assert!(sysctl_name("vm.compaction_proactiveness").is_ok());
        assert!(sysctl_name("net.ipv4.conf.eth0/100.forwarding").is_ok());
        for wrong in [
            "swappiness",
            "/proc/sys/vm/swappiness",
            "vm..swappiness",
            ".vm.swappiness",
            "vm.swappiness.",
            "vm.//.x",
            "vm./.x",
            "vm.swap piness",
            "vm.swap\tpiness",
            "nix-daemon.service",
        ] {
            let error = sysctl_name(wrong).unwrap_err();
            assert!(error.starts_with("sysctl \""), "{wrong}: {error}");
        }
        let split = sysctl_name("kernel.split_lock_mitigate").unwrap_err();
        assert!(split.contains("'disable_split_lock'"), "{split}");
    }

    #[test]
    fn values_are_compared_with_their_white_space_folded_and_keep_is_none() {
        assert_eq!(value("0").unwrap().as_deref(), Some("0"));
        assert_eq!(value(" 4\t4  1 7 ").unwrap().as_deref(), Some("4 4 1 7"));
        assert_eq!(value("keep").unwrap(), None);
        assert!(value("").is_err());
        assert!(value("  ").unwrap_err().contains("keep"));
    }

    #[test]
    fn a_file_that_offers_a_choice_has_the_marked_word_as_its_value() {
        assert_eq!(shown("always [madvise] never\n"), "madvise");
        assert_eq!(
            choices("[none] mq-deadline kyber"),
            Some((
                "none".to_string(),
                vec!["none", "mq-deadline", "kyber"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            ))
        );
        // anything else is taken as it is
        assert_eq!(shown("4\t4\t1\t7\n"), "4 4 1 7");
        assert_eq!(shown("20\n"), "20");
        assert_eq!(choices("[a] [b]"), None);
        assert_eq!(choices("a b"), None);
        assert_eq!(choices("[] a"), None);
        assert_eq!(choices("x[a]"), None);
    }

    fn tree() -> (TempDir, Roots) {
        let dir = TempDir::new("free");
        let roots = Roots::under(dir.path());
        fs::create_dir_all(roots.sys.join("kernel/mm/transparent_hugepage")).unwrap();
        fs::create_dir_all(roots.proc.join("sys/vm")).unwrap();
        fs::create_dir_all(roots.proc.join("sys/net/ipv4/conf/eth0.100")).unwrap();
        (dir, roots)
    }

    #[test]
    fn a_sysctl_is_read_and_written_below_proc_sys() {
        let (_dir, roots) = tree();
        let file = roots.proc.join("sys/vm/compaction_proactiveness");
        fs::write(&file, "20\n").unwrap();
        let mut knob = knob_under("vm.compaction_proactiveness", &roots).unwrap();
        assert_eq!(knob.read().as_deref(), Some("20"));
        assert_eq!(knob.trouble(), None);
        knob.offers("0").unwrap();
        knob.write("0").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "0");

        // a slash in a part is a dot of the file name
        let vlan = roots.proc.join("sys/net/ipv4/conf/eth0.100/forwarding");
        fs::write(&vlan, "1").unwrap();
        let mut knob = knob_under("net.ipv4.conf.eth0/100.forwarding", &roots).unwrap();
        assert_eq!(knob.read().as_deref(), Some("1"));
    }

    #[test]
    fn a_file_that_offers_a_choice_takes_only_its_words() {
        let (_dir, roots) = tree();
        let file = roots.sys.join("kernel/mm/transparent_hugepage/enabled");
        fs::write(&file, "always [madvise] never\n").unwrap();
        let mut knob = knob_under("/sys/kernel/mm/transparent_hugepage/enabled", &roots).unwrap();
        assert_eq!(knob.read().as_deref(), Some("madvise"));
        assert!(knob.offers("always").is_ok());
        assert_eq!(
            knob.offers("sometimes").unwrap_err(),
            "the file offers only always, madvise, never"
        );
    }

    #[test]
    fn a_missing_file_is_not_on_this_machine_and_nothing_is_created() {
        let (_dir, roots) = tree();
        let mut knob = knob_under("vm.no_such_thing", &roots).unwrap();
        assert_eq!(knob.read(), None);
        assert_eq!(
            knob.trouble().as_deref(),
            Some("there is no such file here")
        );
        assert!(knob.write("1").is_err());
        assert!(!roots.proc.join("sys/vm/no_such_thing").exists());
    }

    #[test]
    fn a_file_without_write_permission_is_not_available() {
        let (_dir, roots) = tree();
        let file = roots.proc.join("sys/vm/stat_refresh");
        fs::write(&file, "1").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        let mut knob = knob_under("vm.stat_refresh", &roots).unwrap();
        // its value can be shown, but it is not written
        assert_eq!(knob.read().as_deref(), Some("1"));
        let why = knob.offers("0").unwrap_err();
        assert!(why.starts_with("not available here"), "{why}");
        assert_eq!(knob.trouble(), Some(why));
    }

    #[test]
    fn run_by_a_user_it_asks_what_root_may_write() {
        if as_root() {
            return;
        }
        let (_dir, roots) = tree();
        // root may write it, its owner may not: as the user, `access` says "Permission denied"
        let file = roots.proc.join("sys/vm/compaction_proactiveness");
        fs::write(&file, "20").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o024)).unwrap();
        let mut knob = knob_under("vm.compaction_proactiveness", &roots).unwrap();
        assert_eq!(knob.trouble(), None);
        assert_eq!(knob.offers("0"), Ok(()));
        // what not even root may write stays unavailable
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(knob.trouble().unwrap().starts_with("not available here"));
    }

    #[test]
    fn a_value_the_file_does_not_offer_is_named_whoever_may_write_it() {
        let (_dir, roots) = tree();
        let file = roots.sys.join("kernel/mm/transparent_hugepage/enabled");
        fs::write(&file, "always [madvise] never\n").unwrap();
        let mut knob = knob_under("/sys/kernel/mm/transparent_hugepage/enabled", &roots).unwrap();
        // no write bit: not even root may write it, and still a wrong value is said first
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(
            knob.offers("bfq-turbo").unwrap_err(),
            "the file offers only always, madvise, never"
        );
        assert!(knob
            .offers("always")
            .unwrap_err()
            .starts_with("not available here"));
    }

    #[test]
    fn a_symbolic_link_out_of_the_tree_is_refused() {
        let (dir, roots) = tree();
        let outside = dir.path().join("etc-shadow");
        fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, roots.sys.join("kernel/mm/escape")).unwrap();
        let mut knob = knob_under("/sys/kernel/mm/escape", &roots).unwrap();
        assert_eq!(knob.read(), None);
        assert!(knob.write("x").is_err());
        assert!(knob.offers("x").unwrap_err().contains("outside /sys"));
        assert!(knob.trouble().unwrap().contains("outside /sys"));
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");

        // a link that stays inside is followed, as sysfs has many
        let real = roots.sys.join("kernel/mm/transparent_hugepage/defrag");
        fs::write(&real, "[madvise] never").unwrap();
        std::os::unix::fs::symlink(&real, roots.sys.join("kernel/mm/defrag")).unwrap();
        let mut inside = knob_under("/sys/kernel/mm/defrag", &roots).unwrap();
        assert_eq!(inside.read().as_deref(), Some("madvise"));

        // and one that leads to a file of a built-in setting is refused as well
        let x3d = roots
            .sys
            .join("bus/platform/drivers/amd_x3d_vcache/AMDI0101:00");
        fs::create_dir_all(&x3d).unwrap();
        fs::write(x3d.join("amd_x3d_mode"), "frequency").unwrap();
        std::os::unix::fs::symlink(x3d.join("amd_x3d_mode"), roots.sys.join("kernel/mode"))
            .unwrap();
        let mut alias = knob_under("/sys/kernel/mode", &roots).unwrap();
        assert!(alias.offers("cache").unwrap_err().contains("'x3d_mode'"));
        assert!(alias.write("cache").is_err());
    }

    #[test]
    fn names_that_lead_to_one_file_have_the_files_own_name() {
        let (_dir, roots) = tree();
        let queue = roots.sys.join("devices/pci0/block/sda/queue");
        fs::create_dir_all(&queue).unwrap();
        fs::write(queue.join("scheduler"), "[mq-deadline] kyber none\n").unwrap();
        fs::create_dir_all(roots.sys.join("block")).unwrap();
        fs::create_dir_all(roots.sys.join("class/block")).unwrap();
        std::os::unix::fs::symlink("../devices/pci0/block/sda", roots.sys.join("block/sda"))
            .unwrap();
        std::os::unix::fs::symlink(
            "../../devices/pci0/block/sda",
            roots.sys.join("class/block/sda"),
        )
        .unwrap();
        let file = "/sys/devices/pci0/block/sda/queue/scheduler";
        for name in [
            "/sys/block/sda/queue/scheduler",
            "/sys/class/block/sda/queue/scheduler",
            file,
        ] {
            assert_eq!(file_name(name, &roots).as_deref(), Some(file), "{name}");
        }
        // a sysctl by its dotted name, a dot of the file name as '/'
        fs::write(
            roots.proc.join("sys/net/ipv4/conf/eth0.100/forwarding"),
            "0",
        )
        .unwrap();
        let sysctl = "net.ipv4.conf.eth0/100.forwarding";
        assert_eq!(file_name(sysctl, &roots).as_deref(), Some(sysctl));
        // no file, no name
        assert_eq!(file_name("/sys/block/sdb/queue/scheduler", &roots), None);
    }

    #[test]
    fn a_sysctl_that_asks_for_a_capability_the_service_lacks_is_named_with_it() {
        assert_eq!(capability("kernel.numa_balancing"), Some("CAP_SYS_ADMIN"));
        assert_eq!(capability("vm.mmap_min_addr"), Some("CAP_SYS_RAWIO"));
        assert_eq!(capability("vm.swappiness"), None);
        assert_eq!(capability("/sys/kernel/mm/ksm/run"), None);
        assert_eq!(
            packaged_without("kernel.sched_schedstats").as_deref(),
            Some("not available here: needs CAP_SYS_ADMIN, which the service does not have")
        );
        // the service keeps CAP_SYS_PTRACE: Yama's setting is no matter of capabilities
        assert_eq!(packaged_without("kernel.yama.ptrace_scope"), None);
        assert_eq!(packaged_without("vm.compaction_proactiveness"), None);

        // what the service learns from its own try
        let eperm = io::Error::from_raw_os_error(libc::EPERM);
        assert_eq!(
            refused_write(&eperm, "kernel.numa_balancing").as_deref(),
            Some("not available here: needs CAP_SYS_ADMIN, which the service does not have")
        );
        assert!(refused_write(&eperm, "kernel.something_new")
            .unwrap()
            .contains("asks for a capability the service does not have"));
        let eacces = io::Error::from_raw_os_error(libc::EACCES);
        assert_eq!(refused_write(&eacces, "kernel.numa_balancing"), None);
    }

    #[test]
    fn a_readable_sysctl_is_tried_with_a_write_of_nothing_that_leaves_it_alone() {
        let (_dir, roots) = tree();
        let file = roots.proc.join("sys/vm/compaction_proactiveness");
        fs::write(&file, "20\n").unwrap();
        assert_eq!(kernel_refuses(&file, "vm.compaction_proactiveness"), None);
        assert_eq!(fs::read_to_string(&file).unwrap(), "20\n");
        // a sysctl that can only be written is an action: never tried
        fs::set_permissions(&file, fs::Permissions::from_mode(0o200)).unwrap();
        assert_eq!(kernel_refuses(&file, "vm.compaction_proactiveness"), None);
    }

    #[test]
    fn a_network_sysctl_is_not_written_from_a_network_namespace_of_its_own() {
        let (_dir, roots) = tree();
        let forwarding = roots.proc.join("sys/net/ipv4/conf/eth0.100/forwarding");
        fs::write(&forwarding, "0").unwrap();
        let mut knob = knob_under("net.ipv4.conf.eth0/100.forwarding", &roots).unwrap();
        // where it cannot be told, the write is tried
        knob.offers("1").unwrap();
        for pid in ["self", "1"] {
            fs::create_dir_all(roots.proc.join(pid).join("ns")).unwrap();
        }
        let link = |pid: &str, target: &str| {
            let path = roots.proc.join(pid).join("ns/net");
            let _ = fs::remove_file(&path);
            std::os::unix::fs::symlink(target, path).unwrap();
        };
        link("1", "net:[4026531840]");
        link("self", "net:[4026531840]");
        knob.offers("1").unwrap();
        // PrivateNetwork=: the service's own namespace
        link("self", "net:[4026532301]");
        let why = knob.offers("1").unwrap_err();
        assert!(
            why.starts_with("not available here") && why.contains("PrivateNetwork="),
            "{why}"
        );
        // other sysctls do not care
        fs::write(roots.proc.join("sys/vm/swappiness"), "60").unwrap();
        knob_under("vm.swappiness", &roots)
            .unwrap()
            .offers("10")
            .unwrap();
        let hostname = knob_under("kernel.hostname", &roots).unwrap();
        assert!(hostname.namespace.is_some());
    }

    #[test]
    fn every_sysctl_links_to_its_section_of_the_kernel_documentation() {
        for (name, link) in [
            (
                "vm.compaction_proactiveness",
                "admin-guide/sysctl/vm.html#compaction-proactiveness",
            ),
            (
                "vm.max_map_count",
                "admin-guide/sysctl/vm.html#max-map-count",
            ),
            (
                "kernel.split_lock_mitigate",
                "admin-guide/sysctl/kernel.html#split-lock-mitigate-x86-only",
            ),
            (
                "kernel.hostname",
                "admin-guide/sysctl/kernel.html#domainname-hostname",
            ),
            ("fs.file-max", "admin-guide/sysctl/fs.html#file-max-file-nr"),
            (
                "net.core.netdev_max_backlog",
                "admin-guide/sysctl/net.html#netdev-max-backlog",
            ),
            // not on the page of net.core: the other page about the network has it
            (
                "net.core.somaxconn",
                "networking/ip-sysctl.html#tcp-variables",
            ),
            (
                "net.ipv4.tcp_congestion_control",
                "networking/ip-sysctl.html#tcp-variables",
            ),
            // not described anywhere: the page it belongs on
            (
                "kernel.sched_autogroup_enabled",
                "admin-guide/sysctl/kernel.html",
            ),
            ("dev.raid.speed_limit_max", "admin-guide/sysctl/index.html"),
        ] {
            assert_eq!(
                kernel_docs_link(name).as_deref(),
                Some(format!("https://docs.kernel.org/{link}").as_str()),
                "{name}"
            );
        }
        assert_eq!(kernel_docs_link("/sys/kernel/mm/ksm/run"), None);
    }

    #[test]
    fn the_settings_gamecore_knows_are_explained_with_their_sources() {
        for name in [
            "vm.compaction_proactiveness",
            "/sys/kernel/mm/transparent_hugepage/enabled",
            "/sys/kernel/mm/transparent_hugepage/defrag",
            "vm.swappiness",
            "vm.max_map_count",
        ] {
            let explained = explain(name);
            let about = explained.about.unwrap_or_else(|| panic!("{name}"));
            assert!(about.len() > 60 && !about.contains("  "), "{name}: {about}");
            assert!(!explained.sources.is_empty(), "{name}");
            assert!(
                explained
                    .sources
                    .iter()
                    .all(|s| s.url.starts_with("https://")),
                "{name}"
            );
            // every name of the catalogue is a valid one
            assert!(Kind::of(name).is_some_and(|kind| self::name(kind, name).is_ok()));
        }
        assert_eq!(known().len(), 5, "a new entry gets a line above");
        let unknown = explain("vm.dirty_ratio");
        assert_eq!(unknown.about, None);
        assert!(unknown.docs.unwrap().ends_with("vm.html#dirty-ratio"));
        // the same words and sources as the tip about the same setting (`gamecore advice`)
        let tip = &crate::advice::MAX_MAP_COUNT;
        let fold = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let explained = explain("vm.max_map_count");
        assert!(
            explained
                .about
                .as_deref()
                .unwrap()
                .ends_with(&fold(tip.why)),
            "{:?} does not say what the tip says: {}",
            explained.about,
            tip.why
        );
        let urls = |sources: Vec<&str>| sources.into_iter().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(
            urls(explained.sources.iter().map(|s| s.url.as_str()).collect()),
            urls(tip.sources.iter().map(|s| s.url).collect())
        );
    }

    #[test]
    fn an_invalid_name_has_no_knob() {
        let roots = Roots::system();
        assert!(knob_under("x3d_mode", &roots).is_none());
        assert!(knob_under("/sys/../etc/passwd", &roots).is_none());
        assert!(knob_under("vm..x", &roots).is_none());
        assert!(knob_under("/etc/passwd", &roots).is_none());
    }
}
