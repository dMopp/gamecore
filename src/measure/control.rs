//! MangoHud's control socket: `gamecore measure` starts MangoHud's log through it, and stops it
//! when the measurement ends, instead of asking for Shift_L+F2 twice.
//!
//! MangoHud 0.8.4 (read on 2026-11-30): with the option `control=NAME` it listens on the
//! abstract Unix socket NAME, `%p` replaced by its process id as the process sees it
//! (`parse_control` in `src/overlay_params.cpp`, `os_socket_listen_abstract` in
//! `src/mesa/util/os_socket.c`). It takes one client at a time, greets it with
//! `:MangoHudControlVersion=1;`, its device and its version, and reads commands `:cmd=param;`:
//! `:logging=1;` starts the log, `:logging=0;` stops it (`parse_command` in `src/control.cpp`).
//! The Vulkan layer, the OpenGL hook and mangoapp all serve it. The other way, changing
//! `log_duration` in the configuration, would not do: a reload of the configuration stops a
//! running log ("Stopped logging because config reloaded", `parse_overlay_config`).

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// The value the window's Benchmark page sets: one socket per process.
pub const SUGGESTED: &str = "mangohud-%p";

/// A connection to MangoHud's control socket.
pub struct Control {
    stream: UnixStream,
    /// The socket's name.
    pub name: String,
    /// What MangoHud said it is (`MangoHud 0.8.4`), if it said so in time.
    pub version: Option<String>,
}

/// The process ids a process has, from the outermost namespace in: the one this side sees,
/// then, in a sandbox such as Flatpak's, the one it sees itself (`NSpid` of its status).
pub fn namespace_pids(status: &str, pid: u32) -> Vec<u32> {
    let mut pids: Vec<u32> = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .map(|rest| {
            rest.split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    if pids.is_empty() {
        pids.push(pid);
    }
    pids
}

/// The socket names MangoHud may listen on for a game: each `control` value, with `%p` as
/// each process id of each of its processes.
pub fn candidates(values: &[String], pids: &[Vec<u32>]) -> Vec<String> {
    let mut names = Vec::new();
    for value in values.iter().filter(|value| !value.is_empty()) {
        let found: Vec<String> = if value.contains("%p") {
            pids.iter()
                .flatten()
                .map(|pid| value.replacen("%p", &pid.to_string(), 1))
                .collect()
        } else {
            vec![value.clone()]
        };
        for name in found {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The abstract Unix sockets of `/proc/net/unix`, by name (without the leading `@`).
pub fn abstract_sockets(proc_net_unix: &str) -> Vec<String> {
    proc_net_unix
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(7))
        .filter_map(|path| path.strip_prefix('@'))
        .map(str::to_string)
        .collect()
}

/// How long MangoHud has to greet a client: it takes one at its next frame.
const GREETING: Duration = Duration::from_secs(1);

/// Connect to the abstract socket `name` without waiting: a socket whose queue is full (its
/// listener never takes a connection) refuses at once instead of holding the caller.
fn connect_now(name: &str) -> io::Result<UnixStream> {
    let bytes = name.as_bytes();
    // SAFETY: a zeroed sockaddr_un is a valid value of it.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() + 1 > address.sun_path.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "name too long"));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // an abstract name: a NUL, then the name, no NUL at the end
    for (at, byte) in bytes.iter().enumerate() {
        address.sun_path[at + 1] = *byte as libc::c_char;
    }
    let length = (std::mem::size_of::<libc::sa_family_t>() + 1 + bytes.len()) as libc::socklen_t;
    // SAFETY: socket(2) and connect(2) with a sockaddr_un that lives on this stack; the
    // descriptor is owned by the UnixStream from here on.
    let stream = unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = UnixStream::from_raw_fd(fd);
        loop {
            let connected = libc::connect(
                fd,
                (&address as *const libc::sockaddr_un).cast::<libc::sockaddr>(),
                length,
            );
            if connected == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            // a signal came in between: try again
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        stream
    };
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// Why a socket MangoHud listens on cannot be used, in words.
fn silence(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::WouldBlock => {
            "its queue is full: MangoHud never takes a connection on it".to_string()
        }
        io::ErrorKind::TimedOut => format!(
            "MangoHud did not take the connection within {} s",
            GREETING.as_secs()
        ),
        _ => error.to_string(),
    }
}

impl Control {
    /// Connect to the abstract socket `name`, and wait for MangoHud's greeting: only a socket
    /// MangoHud takes connections on can start and stop its log. MangoHud serves it in the
    /// Vulkan instance that draws; another one of the same process (DXVK under Proton makes
    /// several) may hold the name and never take a connection.
    pub fn connect(name: &str) -> io::Result<Control> {
        let mut stream = connect_now(name)?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let deadline = Instant::now() + GREETING;
        let mut said = Vec::new();
        let mut buffer = [0u8; 512];
        let greeted = loop {
            let text = String::from_utf8_lossy(&said).into_owned();
            if text.contains(":MangoHudControlVersion=") && text.contains(":MangoHudVersion=") {
                break Some(text);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break text.contains(":MangoHudControlVersion=").then_some(text);
            }
            stream.set_read_timeout(Some(left))?;
            match stream.read(&mut buffer) {
                Ok(0) => break text.contains(":MangoHudControlVersion=").then_some(text),
                Ok(read) => said.extend_from_slice(&buffer[..read]),
                // a signal came in between: read on
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break text.contains(":MangoHudControlVersion=").then_some(text)
                }
                Err(error) => return Err(error),
            }
        };
        let Some(text) = greeted else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no greeting"));
        };
        let version = text
            .split(';')
            .find_map(|part| part.strip_prefix(":MangoHudVersion="))
            .map(str::to_string);
        Ok(Control {
            stream,
            name: name.to_string(),
            version,
        })
    }

    /// Start or stop MangoHud's log.
    pub fn logging(&mut self, on: bool) -> io::Result<()> {
        self.stream
            .write_all(format!(":logging={};", u8::from(on)).as_bytes())
    }
}

/// What came of looking for a game's control socket.
pub enum Found {
    /// MangoHud answered on it.
    Answered(Control),
    /// A socket of the name is there, but MangoHud does not answer on it: its name, and why.
    Silent { name: String, why: String },
    /// None of the names is listened on.
    Absent,
}

/// The control socket of a game: the first of the names its configuration gives (`values`)
/// that is listened on, for the game's processes (`pids`, as this side sees them), and that
/// MangoHud answers on.
pub fn find(values: &[String], pids: &[u32], proc: &Path) -> Found {
    let pids: Vec<Vec<u32>> = pids
        .iter()
        .map(|pid| {
            let status =
                fs::read_to_string(proc.join(pid.to_string()).join("status")).unwrap_or_default();
            namespace_pids(&status, *pid)
        })
        .collect();
    let listening =
        abstract_sockets(&fs::read_to_string(proc.join("net/unix")).unwrap_or_default());
    let mut found = Found::Absent;
    for name in candidates(values, &pids)
        .into_iter()
        .filter(|name| listening.contains(name))
    {
        match Control::connect(&name) {
            Ok(control) => return Found::Answered(control),
            Err(error) => {
                if matches!(found, Found::Absent) {
                    found = Found::Silent {
                        why: silence(&error),
                        name,
                    };
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};

    #[test]
    fn the_names_come_from_the_configuration_and_the_game_s_process_ids() {
        // in Flatpak's sandbox the game has a process id of its own
        let status = "Name:\twine64-preloader\nTgid:\t81234\nNSpid:\t81234\t17\nPPid:\t1\n";
        assert_eq!(namespace_pids(status, 81234), [81234, 17]);
        assert_eq!(namespace_pids("Name:\tx\n", 5), [5]);
        let values = vec![SUGGESTED.to_string(), "mangohud".to_string(), String::new()];
        assert_eq!(
            candidates(&values, &[vec![81234, 17], vec![81240]]),
            [
                "mangohud-81234",
                "mangohud-17",
                "mangohud-81240",
                "mangohud"
            ]
        );
        let unix = "Num       RefCount Protocol Flags    Type St Inode Path\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 41297 @mangohud-17\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 41298 /run/user/1000/bus\n\
            0000000000000000: 00000003 00000000 00000000 0001 03 41299\n";
        assert_eq!(abstract_sockets(unix), ["mangohud-17"]);
    }

    #[test]
    fn the_log_is_started_and_stopped_through_the_socket() {
        let name = format!("gamecore-test-control-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let mangohud = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            // as MangoHud's control_send_connection_string
            client
                .write_all(
                    b":MangoHudControlVersion=1;:DeviceName=llvmpipe;:MangoHudVersion=MangoHud 0.8.4;",
                )
                .unwrap();
            let mut got = String::new();
            client.read_to_string(&mut got).unwrap();
            got
        });
        // listed as /proc/net/unix lists it
        let proc =
            std::env::temp_dir().join(format!("gamecore-control-proc-{}", std::process::id()));
        fs::create_dir_all(proc.join("net")).unwrap();
        fs::create_dir_all(proc.join("4242")).unwrap();
        fs::write(proc.join("4242/status"), "Name:\tgame\nNSpid:\t4242\t9\n").unwrap();
        fs::write(
            proc.join("net/unix"),
            format!("Num RefCount Protocol Flags Type St Inode Path\n0: 2 0 10000 1 1 1 @{name}\n"),
        )
        .unwrap();
        // a name nobody listens on is not tried; the one that is, is used
        let values = vec!["mangohud-%p".to_string(), name.clone()];
        let Found::Answered(mut control) = find(&values, &[4242], &proc) else {
            panic!("MangoHud answered");
        };
        assert_eq!(control.name, name);
        assert_eq!(control.version.as_deref(), Some("MangoHud 0.8.4"));
        control.logging(true).unwrap();
        control.logging(false).unwrap();
        drop(control);
        assert_eq!(mangohud.join().unwrap(), ":logging=1;:logging=0;");
        let _ = fs::remove_dir_all(&proc);
        assert!(matches!(
            find(&values, &[4242], Path::new("/nonexistent")),
            Found::Absent
        ));
    }

    #[test]
    fn a_socket_that_never_takes_a_connection_is_told_and_holds_nobody() {
        // as MangoHud's socket when another Vulkan instance of the game holds it: listened on
        // with a queue of one (os_socket_listen_abstract), never accepted
        let name = format!("gamecore-test-silent-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        // SAFETY: listen(2) on the listener's own descriptor.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);

        // room in the queue: the connection is made, but nobody greets
        let started = Instant::now();
        let error = Control::connect(&name).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        assert!(silence(&error).contains("did not take the connection"));

        // fill the queue as the real test did; then no connect may wait
        let mut held = Vec::new();
        while let Ok(stream) = connect_now(&name) {
            held.push(stream);
            assert!(held.len() < 10, "the queue does not fill");
        }
        let started = Instant::now();
        let error = Control::connect(&name).err().unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(silence(&error).contains("queue is full"));

        // and find says which one is silent
        let proc =
            std::env::temp_dir().join(format!("gamecore-silent-proc-{}", std::process::id()));
        fs::create_dir_all(proc.join("net")).unwrap();
        fs::write(
            proc.join("net/unix"),
            format!("Num RefCount Protocol Flags Type St Inode Path\n0: 2 0 10000 1 1 1 @{name}\n"),
        )
        .unwrap();
        match find(std::slice::from_ref(&name), &[], &proc) {
            Found::Silent { name: silent, why } => {
                assert_eq!(silent, name);
                assert!(why.contains("queue is full"), "{why}");
            }
            _ => panic!("silent"),
        }
        let _ = fs::remove_dir_all(&proc);
        drop(listener);
    }
}
