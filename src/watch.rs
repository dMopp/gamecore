//! Noticing processes cheaply: which processes there are, and when the process of a game ends.
//!
//! A scan lists `/proc` and reads a process in full (owner, command line) only when it has not
//! seen it before. Of a process it knows it reads only the name the kernel keeps for it
//! (`/proc/<pid>/comm`, 16 bytes): `exec` changes that name, and so does a program that renames
//! itself (Wine takes the name of the Windows program it runs). Only then is the process read
//! in full again. A program may also rewrite its command line and leave the name as it is; for
//! that, the first scan at least `SAFETY_NET` after the last such scan reads every command line
//! again (falcond does the same with `poll_interval_ms = 9000`). The processes of running games
//! are read in full at every scan, so that a game process that is gone but not yet collected by
//! its parent (a zombie, without a command line) stops counting at once.
//!
//! `/proc` is read through one open descriptor of the directory: `getdents64` into one buffer,
//! `fstatat` for the owner (no open at all for a process of a system user) and `openat` of
//! `<pid>/comm` or `<pid>/cmdline` relative to it, with every path written into a fixed buffer.
//!
//! The end of a game's process is noticed through a pidfd (`Exits`), which turns readable
//! once the process is gone; the daemon waits on it together with its socket. Where the kernel
//! offers no pidfd (before Linux 5.3) or refuses one, the next scan notices the end, as it did
//! before. Neither needs a right the service did not have already.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::scanner::{self, Proc};

/// How often at most every command line is read again, for a program that rewrites its
/// command line and keeps its name.
pub const SAFETY_NET: Duration = Duration::from_secs(9);

/// The name the kernel keeps for a process, as `/proc/<pid>/comm` gives it; None where it
/// could not be read, which counts as changed at every look.
type Comm = Option<[u8; 16]>;

/// What a scan knows about a process.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// A process of a regular user (uid >= min_uid); its name is compared at every scan.
    User,
    /// A process of a system user. Only its owner is looked at again (one `fstatat`): a
    /// process may start as root and become a user's (`setuid`, or a program that was not
    /// dumpable until its `exec`).
    System,
    /// A kernel thread: a system user's process without a command line when first seen. It
    /// never becomes anything else.
    Kernel,
}

#[derive(Debug, Clone, Copy)]
struct Known {
    kind: Kind,
    comm: Comm,
    /// The scan that last listed it.
    pass: u64,
}

/// What the scans have read, counted for the tests and the debug log.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counts {
    /// Command lines read.
    pub cmdlines: u64,
    /// Names (`comm`) read.
    pub comms: u64,
    /// Scans that read every command line again.
    pub nets: u64,
}

/// The processes as the last scan saw them, and what it takes to see them again cheaply.
pub struct Watch {
    root: PathBuf,
    dir: Option<ProcDir>,
    min_uid: u32,
    known: HashMap<u32, Known>,
    /// The processes of regular users that have a command line, by pid.
    procs: Vec<Proc>,
    pids: Vec<u32>,
    buf: Vec<u8>,
    pass: u64,
    next_net: Option<Instant>,
    pub counts: Counts,
}

impl Watch {
    pub fn new(root: PathBuf) -> Watch {
        Watch {
            root,
            dir: None,
            min_uid: 0,
            known: HashMap::new(),
            procs: Vec::new(),
            pids: Vec::new(),
            buf: Vec::new(),
            pass: 0,
            next_net: None,
            counts: Counts::default(),
        }
    }

    /// Everything is read anew at the next scan.
    pub fn forget(&mut self) {
        self.known.clear();
        self.procs.clear();
        self.next_net = None;
    }

    /// Every process of a regular user (uid >= `min_uid`) that has a command line, by pid,
    /// as `scanner::read_procs` finds them. `always` are read in full whatever their name
    /// says: the processes of the running games.
    pub fn scan(&mut self, now: Instant, min_uid: u32, always: &[u32]) -> &[Proc] {
        if min_uid != self.min_uid {
            self.forget();
            self.min_uid = min_uid;
        }
        if self.dir.is_none() {
            self.dir = ProcDir::open(&self.root);
        }
        let Some(dir) = &mut self.dir else {
            // /proc cannot be opened as a directory: read all of it, as before
            self.known.clear();
            self.procs = scanner::read_procs(&self.root, min_uid);
            return &self.procs;
        };
        let net = self.next_net.is_none_or(|at| now >= at);
        if net {
            self.next_net = Some(now + SAFETY_NET);
            self.counts.nets += 1;
        }
        self.pass += 1;
        dir.list(&mut self.pids);
        self.pids.sort_unstable();
        self.pids.dedup();

        let mut old = std::mem::take(&mut self.procs).into_iter().peekable();
        let mut procs = Vec::with_capacity(old.len() + 16);
        for &pid in &self.pids {
            while old.next_if(|proc| proc.pid < pid).is_some() {}
            let cached = old.next_if(|proc| proc.pid == pid);
            let read = match self.known.get_mut(&pid) {
                None => Read::New,
                Some(known) => {
                    known.pass = self.pass;
                    match known.kind {
                        Kind::Kernel => Read::Keep,
                        Kind::System => {
                            if dir.uid(pid).is_some_and(|uid| uid >= min_uid) {
                                Read::Whole
                            } else {
                                Read::Keep
                            }
                        }
                        Kind::User if always.contains(&pid) => Read::Whole,
                        Kind::User if net => Read::Cmdline(known.comm),
                        Kind::User => {
                            self.counts.comms += 1;
                            let comm = dir.comm(pid);
                            if comm.is_some() && comm == known.comm {
                                Read::Keep
                            } else {
                                Read::Cmdline(comm)
                            }
                        }
                    }
                }
            };
            let (known, proc) = match read {
                Read::Keep => {
                    procs.extend(cached);
                    continue;
                }
                Read::New | Read::Whole => {
                    // the name first: an `exec` between the two reads then shows as a changed
                    // name at the next scan, and the command line is read once more
                    self.counts.comms += 1;
                    let comm = dir.comm(pid);
                    look(
                        dir,
                        pid,
                        min_uid,
                        comm,
                        read == Read::New,
                        &mut self.buf,
                        &mut self.counts,
                    )
                }
                Read::Cmdline(comm) => look(
                    dir,
                    pid,
                    min_uid,
                    comm,
                    false,
                    &mut self.buf,
                    &mut self.counts,
                ),
            };
            match known {
                Some(kind) => {
                    self.known.insert(
                        pid,
                        Known {
                            pass: self.pass,
                            ..kind
                        },
                    );
                }
                // gone while it was read
                None => {
                    self.known.remove(&pid);
                }
            }
            procs.extend(proc);
        }
        let pass = self.pass;
        self.known.retain(|_, known| known.pass == pass);
        self.procs = procs;
        &self.procs
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Read {
    /// Not seen before: in full, and for a system user's process whether it is a kernel thread.
    New,
    /// Owner and command line, with the name read first.
    Whole,
    /// Owner and command line; the name is the one given (already read, or kept by the
    /// safety net, which reads no names).
    Cmdline(Comm),
    /// As it was.
    Keep,
}

/// One process read in full: what is known about it from now on (None: it is gone) and, for a
/// regular user's process with a command line, the process.
fn look(
    dir: &ProcDir,
    pid: u32,
    min_uid: u32,
    comm: Comm,
    first: bool,
    buf: &mut Vec<u8>,
    counts: &mut Counts,
) -> (Option<Known>, Option<Proc>) {
    let Some(uid) = dir.uid(pid) else {
        return (None, None);
    };
    let known = |kind| {
        Some(Known {
            kind,
            comm,
            pass: 0,
        })
    };
    if uid < min_uid {
        if !first {
            return (known(Kind::System), None);
        }
        // a kernel thread has no command line; it is never looked at again
        counts.cmdlines += 1;
        return match dir.cmdline(pid, buf) {
            Some(()) if buf.is_empty() => (known(Kind::Kernel), None),
            Some(()) => (known(Kind::System), None),
            None => (None, None),
        };
    }
    counts.cmdlines += 1;
    match dir.cmdline(pid, buf) {
        Some(()) => (known(Kind::User), scanner::parse_cmdline(pid, uid, buf)),
        None => (None, None),
    }
}

/// `/proc` through one open descriptor of the directory.
struct ProcDir {
    fd: OwnedFd,
    dents: Vec<u8>,
}

/// `<pid>/<file>\0` into `out`; the length without the NUL.
fn path(out: &mut [u8; 32], pid: u32, file: &[u8]) -> usize {
    let mut digits = [0u8; 10];
    let mut rest = pid;
    let mut count = 0;
    loop {
        digits[count] = b'0' + (rest % 10) as u8;
        count += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    let mut at = 0;
    for digit in digits[..count].iter().rev() {
        out[at] = *digit;
        at += 1;
    }
    if !file.is_empty() {
        out[at] = b'/';
        at += 1;
        out[at..at + file.len()].copy_from_slice(file);
        at += file.len();
    }
    out[at] = 0;
    at
}

impl ProcDir {
    fn open(root: &Path) -> Option<ProcDir> {
        let root = CString::new(root.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: a valid C string; the descriptor returned is ours alone.
        let fd = unsafe {
            libc::open(
                root.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        // SAFETY: the kernel has just handed us this descriptor.
        (fd >= 0).then(|| ProcDir {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            dents: vec![0; 32 * 1024],
        })
    }

    /// Every numeric entry of the directory into `pids`.
    fn list(&mut self, pids: &mut Vec<u32>) {
        pids.clear();
        // SAFETY: a valid descriptor; rewinding a directory starts the listing anew.
        unsafe { libc::lseek(self.fd.as_raw_fd(), 0, libc::SEEK_SET) };
        loop {
            // SAFETY: `dents` is valid for writing its whole length.
            let count = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    self.fd.as_raw_fd(),
                    self.dents.as_mut_ptr(),
                    self.dents.len(),
                )
            };
            if count <= 0 {
                return;
            }
            let filled = &self.dents[..count as usize];
            let mut at = 0;
            // struct linux_dirent64: d_ino u64, d_off i64, d_reclen u16, d_type u8, d_name
            while at + 19 < filled.len() {
                let reclen = u16::from_ne_bytes([filled[at + 16], filled[at + 17]]) as usize;
                if reclen == 0 || at + reclen > filled.len() {
                    return;
                }
                let name = &filled[at + 19..at + reclen];
                let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
                if !name.is_empty() && name.len() <= 10 && name.iter().all(u8::is_ascii_digit) {
                    let pid = name
                        .iter()
                        .fold(0u64, |pid, digit| pid * 10 + u64::from(digit - b'0'));
                    if let Ok(pid) = u32::try_from(pid) {
                        pids.push(pid);
                    }
                }
                at += reclen;
            }
        }
    }

    fn open_at(&self, pid: u32, file: &[u8]) -> Option<OwnedFd> {
        let mut name = [0u8; 32];
        path(&mut name, pid, file);
        // SAFETY: a NUL-terminated path relative to our directory.
        let fd = unsafe {
            libc::openat(
                self.fd.as_raw_fd(),
                name.as_ptr().cast(),
                libc::O_RDONLY | libc::O_CLOEXEC,
            )
        };
        // SAFETY: the kernel has just handed us this descriptor.
        (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// The owner of `<pid>`, or None when it is gone.
    fn uid(&self, pid: u32) -> Option<u32> {
        let mut name = [0u8; 32];
        path(&mut name, pid, b"");
        // SAFETY: a zeroed `stat` for the kernel to fill; a NUL-terminated relative path.
        unsafe {
            let mut stat: libc::stat = std::mem::zeroed();
            (libc::fstatat(self.fd.as_raw_fd(), name.as_ptr().cast(), &mut stat, 0) == 0)
                .then_some(stat.st_uid)
        }
    }

    /// The whole of `<pid>/cmdline` into `buf`; None when it is gone.
    fn cmdline(&self, pid: u32, buf: &mut Vec<u8>) -> Option<()> {
        let fd = self.open_at(pid, b"cmdline")?;
        buf.clear();
        let mut piece = [0u8; 4096];
        loop {
            match read(&fd, &mut piece) {
                Ok(0) => return Some(()),
                Ok(count) => buf.extend_from_slice(&piece[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }

    /// `<pid>/comm`, padded with NULs.
    fn comm(&self, pid: u32) -> Comm {
        let fd = self.open_at(pid, b"comm")?;
        let mut comm = [0u8; 16];
        let count = loop {
            match read(&fd, &mut comm) {
                Ok(count) => break count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        };
        comm[count..].fill(0);
        Some(comm)
    }
}

fn read(fd: &OwnedFd, into: &mut [u8]) -> io::Result<usize> {
    // SAFETY: `into` is valid for writing its whole length.
    let count = unsafe { libc::read(fd.as_raw_fd(), into.as_mut_ptr().cast(), into.len()) };
    if count < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(count as usize)
    }
}

/// How a pidfd is opened; the tests put in one that fails.
type Open = fn(u32) -> io::Result<OwnedFd>;

fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| io::Error::from_raw_os_error(libc::ESRCH))?;
    // SAFETY: pidfd_open(pid, 0) has no memory arguments; the descriptor returned is ours
    // alone and carries O_CLOEXEC.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has just handed us this descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// A pidfd for each process of the running games: readable once that process is gone.
pub struct Exits {
    fds: BTreeMap<u32, OwnedFd>,
    /// Gone, but still among the games' processes: not watched again.
    ended: BTreeSet<u32>,
    /// pidfds can be used here.
    enabled: bool,
    /// A process was gone before it could be watched: the next scan is due at once.
    missed: bool,
    open: Open,
}

impl Exits {
    /// `enabled`: the daemon reads the real `/proc`, whose pids a pidfd names.
    pub fn new(enabled: bool) -> Exits {
        Exits::with_open(enabled, pidfd_open)
    }

    fn with_open(enabled: bool, open: Open) -> Exits {
        Exits {
            fds: BTreeMap::new(),
            ended: BTreeSet::new(),
            enabled,
            missed: false,
            open,
        }
    }

    /// Watch exactly these processes from now on.
    pub fn watch(&mut self, pids: impl IntoIterator<Item = u32>) {
        let wanted: BTreeSet<u32> = pids.into_iter().collect();
        self.fds.retain(|pid, _| wanted.contains(pid));
        self.ended.retain(|pid| wanted.contains(pid));
        if !self.enabled {
            return;
        }
        for pid in wanted {
            if self.fds.contains_key(&pid) || self.ended.contains(&pid) {
                continue;
            }
            match (self.open)(pid) {
                Ok(fd) => {
                    self.fds.insert(pid, fd);
                }
                // asked for once: it stays among the wanted until the grace period is over
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {
                    self.missed = true;
                    self.ended.insert(pid);
                }
                // no pidfd here (a kernel before 5.3, or refused): the scans notice the end
                Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) => {
                    crate::log::debug(|| {
                        format!(
                            "the end of a game is noticed by the scans only: pidfd_open: {error}"
                        )
                    });
                    self.enabled = false;
                    self.fds.clear();
                    return;
                }
                // this one process is left to the scans
                Err(_) => {}
            }
        }
    }

    /// The descriptors to wait on.
    pub fn fds(&self) -> Vec<RawFd> {
        self.fds.values().map(AsRawFd::as_raw_fd).collect()
    }

    /// The watched processes that are gone, no longer watched from now on.
    pub fn take_ended(&mut self) -> Vec<u32> {
        if self.fds.is_empty() {
            return Vec::new();
        }
        let mut polled: Vec<libc::pollfd> = self
            .fds
            .values()
            .map(|fd| libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: `polled` is a valid array of its length for the duration of the call.
        let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, 0) };
        if ready <= 0 {
            return Vec::new();
        }
        let gone: Vec<u32> = self
            .fds
            .keys()
            .zip(&polled)
            .filter(|(_, polled)| polled.revents != 0)
            .map(|(pid, _)| *pid)
            .collect();
        for pid in &gone {
            self.fds.remove(pid);
            self.ended.insert(*pid);
        }
        gone
    }

    /// A process was gone before it could be watched (once).
    pub fn take_missed(&mut self) -> bool {
        std::mem::take(&mut self.missed)
    }

    /// Whether the end of a game is noticed at once here.
    #[cfg(test)]
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

/// Wait at most `timeout` for one of `fds` to turn readable; whether one did.
pub fn wait(fds: &[RawFd], timeout: Duration) -> bool {
    if fds.is_empty() {
        std::thread::sleep(timeout);
        return false;
    }
    let mut polled: Vec<libc::pollfd> = fds
        .iter()
        .map(|fd| libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let millis = timeout.as_millis().min(1000) as libc::c_int;
    // SAFETY: `polled` is a valid array of its length for the duration of the call.
    unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, millis) > 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{end_proc, fake_proc, TempDir};
    use std::fs;

    fn set_comm(root: &Path, pid: u32, comm: &str) {
        fs::write(root.join(pid.to_string()).join("comm"), format!("{comm}\n")).unwrap();
    }

    /// A process as /proc shows it: its command line and its name.
    fn named_proc(root: &Path, pid: u32, comm: &str, argv: &[&str]) {
        fake_proc(root, pid, argv);
        set_comm(root, pid, comm);
    }

    fn seconds(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    fn first_args(procs: &[Proc]) -> Vec<(u32, &str)> {
        procs
            .iter()
            .map(|proc| (proc.pid, proc.argv[0].as_str()))
            .collect()
    }

    #[test]
    fn paths_relative_to_proc() {
        let mut buf = [0u8; 32];
        let len = path(&mut buf, 4194304, b"cmdline");
        assert_eq!(&buf[..len], b"4194304/cmdline");
        assert_eq!(buf[len], 0);
        let len = path(&mut buf, 0, b"");
        assert_eq!(&buf[..len], b"0");
        let len = path(&mut buf, u32::MAX, b"comm");
        assert_eq!(&buf[..len], b"4294967295/comm");
    }

    #[test]
    fn a_known_process_is_read_again_only_when_its_name_changes() {
        let dir = TempDir::new("watch-comm");
        let root = dir.path();
        named_proc(
            root,
            100,
            "wine64-preload",
            &["wine64-preloader", "--launcher"],
        );
        named_proc(root, 101, "bash", &["bash"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        let procs = watch.scan(start, 0, &[]);
        assert_eq!(
            first_args(procs),
            [(100, "wine64-preloader"), (101, "bash")]
        );
        let before = watch.counts;
        assert_eq!(before.cmdlines, 2);

        // nothing changed: only the names are read
        watch.scan(seconds(start, 3), 0, &[]);
        assert_eq!(watch.counts.cmdlines, before.cmdlines);
        assert_eq!(watch.counts.comms, before.comms + 2);

        // Wine renames itself after the Windows program: the next scan reads that one again
        fake_proc(root, 100, &[r"C:\Games\Game.exe"]);
        set_comm(root, 100, "Game.exe");
        let procs = watch.scan(seconds(start, 6), 0, &[]);
        assert_eq!(
            first_args(procs),
            [(100, r"C:\Games\Game.exe"), (101, "bash")]
        );
        assert_eq!(watch.counts.cmdlines, before.cmdlines + 1);
        assert_eq!(watch.counts.nets, 1);
    }

    #[test]
    fn a_command_line_rewritten_under_the_same_name_is_seen_by_the_safety_net() {
        let dir = TempDir::new("watch-net");
        let root = dir.path();
        named_proc(root, 200, "shamgame", &["placeholder"]);
        named_proc(root, 201, "bash", &["bash"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        watch.scan(start, 0, &[]);

        // only the command line changes, the name stays: the regular scans do not see it
        fake_proc(root, 200, &[r"C:\Game\Game.exe"]);
        for at in [3, 6, 8] {
            let procs = watch.scan(seconds(start, at), 0, &[]);
            assert_eq!(procs[0].argv, ["placeholder"], "after {at} s");
        }
        // the first scan 9 s after the last one that read every command line does it again,
        // and reads no name
        let before = watch.counts;
        let procs = watch.scan(seconds(start, 9), 0, &[]);
        assert_eq!(procs[0].argv, [r"C:\Game\Game.exe"]);
        assert_eq!(watch.counts.nets, before.nets + 1);
        assert_eq!(watch.counts.cmdlines, before.cmdlines + 2);
        assert_eq!(watch.counts.comms, before.comms);

        // the next one is 9 s after that one, however many scans come between
        fake_proc(root, 200, &["placeholder again"]);
        for at in [10, 11, 12, 15, 17] {
            let procs = watch.scan(seconds(start, at), 0, &[]);
            assert_eq!(procs[0].argv, [r"C:\Game\Game.exe"], "after {at} s");
        }
        let procs = watch.scan(seconds(start, 18), 0, &[]);
        assert_eq!(procs[0].argv, ["placeholder again"]);
        assert_eq!(watch.counts.nets, before.nets + 2);
    }

    #[test]
    fn a_name_changed_while_the_safety_net_ran_is_seen_by_the_next_scan() {
        // the safety net keeps the name it had; one that changed since differs at the next scan
        let dir = TempDir::new("watch-net-comm");
        let root = dir.path();
        named_proc(root, 210, "launcher", &["launcher"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        watch.scan(start, 0, &[]);
        set_comm(root, 210, "game");
        watch.scan(seconds(start, 9), 0, &[]);
        let before = watch.counts.cmdlines;
        fake_proc(root, 210, &["game"]);
        let procs = watch.scan(seconds(start, 12), 0, &[]);
        assert_eq!(procs[0].argv, ["game"]);
        assert_eq!(watch.counts.cmdlines, before + 1);
    }

    #[test]
    fn the_processes_of_games_are_read_at_every_scan() {
        let dir = TempDir::new("watch-games");
        let root = dir.path();
        named_proc(root, 300, "game", &["game"]);
        named_proc(root, 301, "other", &["other"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        watch.scan(start, 0, &[300]);
        // both end, and nobody has collected them yet: they are still listed, with their
        // names, but without a command line
        fs::write(root.join("300/cmdline"), "").unwrap();
        fs::write(root.join("301/cmdline"), "").unwrap();
        let procs = watch.scan(seconds(start, 1), 0, &[300]);
        // the game's process counts no more; the other one is seen by the safety net
        assert_eq!(first_args(procs), [(301, "other")]);
        let procs = watch.scan(seconds(start, 9), 0, &[300]);
        assert!(procs.is_empty(), "{procs:?}");
    }

    #[test]
    fn new_processes_are_read_in_full_and_gone_ones_are_forgotten() {
        let dir = TempDir::new("watch-new");
        let root = dir.path();
        named_proc(root, 400, "bash", &["bash"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        watch.scan(start, 0, &[]);
        named_proc(root, 401, "steam", &["steam"]);
        named_proc(
            root,
            399,
            "reaper",
            &["reaper", "SteamLaunch", "AppId=1", "--", "x"],
        );
        let procs = watch.scan(seconds(start, 1), 0, &[]);
        assert_eq!(
            first_args(procs),
            [(399, "reaper"), (400, "bash"), (401, "steam")]
        );
        end_proc(root, 400);
        let procs = watch.scan(seconds(start, 2), 0, &[]);
        assert_eq!(first_args(procs), [(399, "reaper"), (401, "steam")]);
        assert_eq!(watch.known.len(), 2);
        // the pid is given to another process: new to the scan, whatever it is called
        named_proc(root, 400, "bash", &["bash", "-c", "other"]);
        let procs = watch.scan(seconds(start, 3), 0, &[]);
        assert_eq!(procs[1].argv, ["bash", "-c", "other"]);
    }

    #[test]
    fn a_process_whose_name_cannot_be_read_is_read_in_full_every_time() {
        let dir = TempDir::new("watch-no-comm");
        let root = dir.path();
        fake_proc(root, 500, &["first"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        watch.scan(start, 0, &[]);
        fake_proc(root, 500, &["second"]);
        let procs = watch.scan(seconds(start, 1), 0, &[]);
        assert_eq!(procs[0].argv, ["second"]);
    }

    #[test]
    fn processes_of_system_users_and_kernel_threads() {
        // every fake process belongs to whoever runs the test: below u32::MAX
        let dir = TempDir::new("watch-system");
        let root = dir.path();
        named_proc(root, 2, "kthreadd", &[]);
        fs::write(root.join("2/cmdline"), "").unwrap();
        named_proc(root, 600, "systemd", &["/sbin/init"]);
        let mut watch = Watch::new(root.to_path_buf());
        let start = Instant::now();
        assert!(watch.scan(start, u32::MAX, &[]).is_empty());
        assert_eq!(watch.known[&2].kind, Kind::Kernel);
        assert_eq!(watch.known[&600].kind, Kind::System);
        // looked at again: the owner of the system process only, neither name nor command line
        let before = watch.counts;
        watch.scan(seconds(start, 1), u32::MAX, &[]);
        watch.scan(seconds(start, 9), u32::MAX, &[]);
        assert_eq!(watch.counts.cmdlines, before.cmdlines);
        assert_eq!(watch.counts.comms, before.comms);
        // another min_uid: read anew
        let procs = watch.scan(seconds(start, 10), 0, &[]);
        assert_eq!(first_args(procs), [(600, "/sbin/init")]);
    }

    #[test]
    fn a_tree_that_is_not_a_directory_is_read_the_plain_way() {
        let dir = TempDir::new("watch-missing");
        let mut watch = Watch::new(dir.path().join("absent"));
        assert!(watch.scan(Instant::now(), 0, &[]).is_empty());
    }

    #[test]
    fn the_real_proc_reads_as_scanner_reads_it() {
        let mut watch = Watch::new(PathBuf::from("/proc"));
        let me = std::process::id();
        let start = Instant::now();
        for at in [0, 3, 9] {
            let procs = watch.scan(seconds(start, at), 0, &[]);
            let own = procs.iter().find(|proc| proc.pid == me).unwrap();
            let plain = scanner::read_proc(Path::new("/proc"), me, 0).unwrap();
            assert_eq!(own.argv, plain.argv);
            assert_eq!(own.uid, plain.uid);
            assert!(procs.windows(2).all(|pair| pair[0].pid < pair[1].pid));
        }
        assert!(watch.known.values().any(|known| known.kind == Kind::User));
    }

    fn sleeper() -> std::process::Child {
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep")
    }

    #[test]
    fn the_end_of_a_watched_process_is_noticed_at_once() {
        let mut child = sleeper();
        let pid = child.id();
        let mut exits = Exits::new(true);
        exits.watch([pid]);
        if !exits.enabled() {
            eprintln!("no pidfd here; the fallback is tested on its own");
            child.kill().unwrap();
            child.wait().unwrap();
            return;
        }
        assert_eq!(exits.fds().len(), 1);
        assert!(!wait(&exits.fds(), Duration::from_millis(20)));
        assert!(exits.take_ended().is_empty());
        child.kill().unwrap();
        // readable as soon as it is gone, collected by its parent or not
        let began = Instant::now();
        assert!(wait(&exits.fds(), Duration::from_secs(5)));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert_eq!(exits.take_ended(), [pid]);
        assert!(exits.fds().is_empty());
        // still among the games' processes until a scan says otherwise: not watched again
        exits.watch([pid]);
        assert!(exits.fds().is_empty());
        assert!(!exits.take_missed());
        child.wait().unwrap();
        exits.watch([]);
        assert!(exits.ended.is_empty());
    }

    #[test]
    fn a_process_gone_before_it_is_watched_asks_for_a_scan_at_once() {
        let mut child = std::process::Command::new("true").spawn().expect("true");
        let pid = child.id();
        child.wait().unwrap();
        let mut exits = Exits::new(true);
        exits.watch([pid]);
        if !exits.enabled() {
            return;
        }
        assert!(exits.fds().is_empty());
        assert!(exits.take_missed());
        assert!(!exits.take_missed());
        // still one of the game's processes while the grace period runs: no scan after scan
        exits.watch([pid]);
        assert!(!exits.take_missed());
    }

    #[test]
    fn without_pidfds_the_scans_notice_the_end() {
        // a kernel before 5.3 (ENOSYS), or a filter that refuses the call (EPERM)
        fn no_pidfd(_: u32) -> io::Result<OwnedFd> {
            Err(io::Error::from_raw_os_error(libc::ENOSYS))
        }
        fn refused(_: u32) -> io::Result<OwnedFd> {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        }
        for open in [no_pidfd as Open, refused] {
            let mut exits = Exits::with_open(true, open);
            exits.watch([1, 2, 3]);
            assert!(!exits.enabled());
            assert!(exits.fds().is_empty());
            assert!(exits.take_ended().is_empty());
            assert!(!exits.take_missed());
            // and it is not tried again
            exits.watch([4]);
            assert!(exits.fds().is_empty());
        }
        // any other error leaves only that one process to the scans
        fn invalid(_: u32) -> io::Result<OwnedFd> {
            Err(io::Error::from_raw_os_error(libc::EINVAL))
        }
        let mut exits = Exits::with_open(true, invalid);
        exits.watch([1]);
        assert!(exits.enabled());
        assert!(exits.fds().is_empty());
        // and a daemon on a tree of its own does not use pidfds at all
        let mut off = Exits::new(false);
        off.watch([std::process::id()]);
        assert!(off.fds().is_empty());
        // waiting on nothing waits for the time given
        let began = Instant::now();
        assert!(!wait(&[], Duration::from_millis(30)));
        assert!(began.elapsed() >= Duration::from_millis(30));
    }
}
