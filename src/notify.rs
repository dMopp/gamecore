//! Tell systemd what the daemon is doing: the `sd_notify` protocol, spoken directly.
//!
//! A service of `Type=notify` gets the address of a datagram socket in `$NOTIFY_SOCKET` and
//! sends it short texts such as `READY=1`. That is all there is to it, so no library is needed.
//! Without the variable (started by hand, another service manager) every call does nothing.
//!
//! With `WatchdogSec=` in the unit systemd also sets `$WATCHDOG_USEC` and expects a
//! `WATCHDOG=1` at least that often; a daemon that hangs is then killed and started again.

use std::ffi::OsStr;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::{Duration, Instant};

use crate::log;

pub struct Notifier {
    socket: Option<(UnixDatagram, SocketAddr)>,
    /// How often systemd wants to hear from the daemon, when it watches it.
    watchdog: Option<Duration>,
    last_ping: Option<Instant>,
    failed: bool,
}

impl Notifier {
    /// What systemd put into the environment of this process. The variables are removed from
    /// it, so that no program the daemon starts inherits them: they are meant for the daemon.
    pub fn from_env() -> Notifier {
        let take = |name: &str| {
            let value = std::env::var_os(name);
            std::env::remove_var(name);
            value
        };
        let socket = take("NOTIFY_SOCKET");
        let usec = take("WATCHDOG_USEC");
        let pid = take("WATCHDOG_PID");
        let notifier = Notifier::new(
            socket.as_deref(),
            usec.as_deref(),
            pid.as_deref(),
            std::process::id(),
        );
        if let (Some(address), None) = (socket, &notifier.socket) {
            log::warn(format!(
                "NOTIFY_SOCKET={} is not an address this program can use; systemd will not \
                 hear from it",
                address.to_string_lossy()
            ));
        }
        notifier
    }

    fn new(
        socket: Option<&OsStr>,
        watchdog_usec: Option<&OsStr>,
        watchdog_pid: Option<&OsStr>,
        own_pid: u32,
    ) -> Notifier {
        let socket = socket.and_then(address).and_then(|address| {
            // not connected: systemd may replace its socket, and every message stands alone
            Some((UnixDatagram::unbound().ok()?, address))
        });
        let number = |value: Option<&OsStr>| value?.to_str()?.parse::<u64>().ok();
        // The watchdog is meant for this process only if WATCHDOG_PID is absent or names it
        // (sd_watchdog_enabled(3)); a zero interval means there is none.
        let meant_for_us = watchdog_pid.is_none() || number(watchdog_pid) == Some(own_pid.into());
        let watchdog = number(watchdog_usec)
            .filter(|usec| *usec > 0 && meant_for_us && socket.is_some())
            .map(Duration::from_micros);
        Notifier {
            socket,
            watchdog,
            last_ping: None,
            failed: false,
        }
    }

    /// Does systemd wait to hear that the daemon is ready? Not where it was started by hand.
    pub fn waits(&self) -> bool {
        self.socket.is_some()
    }

    /// Start-up is complete, or a reload is: the daemon works with its configuration.
    pub fn ready(&mut self) {
        self.send("READY=1");
    }

    /// The daemon begins to load its configuration again; `ready` must follow. The timestamp
    /// lets systemd tell this reload from an earlier one (`Type=notify-reload`).
    pub fn reloading(&mut self) {
        self.send(&format!("RELOADING=1\nMONOTONIC_USEC={}", monotonic_usec()));
    }

    /// The daemon begins to shut down.
    pub fn stopping(&mut self) {
        self.send("STOPPING=1");
    }

    /// The daemon is alive. Call it often; a message goes out twice per watchdog interval, as
    /// sd_watchdog_enabled(3) recommends, and none at all when systemd does not watch.
    pub fn alive(&mut self, now: Instant) {
        let Some(interval) = self.watchdog else {
            return;
        };
        let due = self
            .last_ping
            .is_none_or(|last| now.saturating_duration_since(last) >= interval / 2);
        if due {
            self.last_ping = Some(now);
            self.send("WATCHDOG=1");
        }
    }

    fn send(&mut self, state: &str) {
        let Some((socket, address)) = &self.socket else {
            return;
        };
        log::debug(|| format!("to systemd: {}", state.replace('\n', " ")));
        match socket.send_to_addr(state.as_bytes(), address) {
            Ok(_) => self.failed = false,
            // say it once, not with every watchdog message
            Err(error) if !self.failed => {
                self.failed = true;
                log::warn(format!("cannot notify systemd ({state:?}): {error}"));
            }
            Err(_) => {}
        }
    }
}

/// `$NOTIFY_SOCKET` as an address: a path, or with a leading `@` a name in the abstract
/// namespace. Anything else (systemd also knows `vsock:` for virtual machines) is not for a
/// service on the host.
fn address(value: &OsStr) -> Option<SocketAddr> {
    let bytes = value.as_bytes();
    match bytes.first()? {
        b'/' => SocketAddr::from_pathname(value).ok(),
        b'@' => SocketAddr::from_abstract_name(&bytes[1..]).ok(),
        _ => None,
    }
}

fn monotonic_usec() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid timespec to write to; CLOCK_MONOTONIC always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn for_socket(socket: &OsStr, watchdog_usec: Option<&str>) -> Notifier {
        let usec = watchdog_usec.map(OsStr::new);
        Notifier::new(Some(socket), usec, None, std::process::id())
    }

    fn receive(socket: &UnixDatagram) -> Option<String> {
        socket.set_nonblocking(true).unwrap();
        let mut buffer = [0u8; 256];
        let length = socket.recv(&mut buffer).ok()?;
        Some(String::from_utf8_lossy(&buffer[..length]).into_owned())
    }

    #[test]
    fn the_states_arrive_at_the_socket_systemd_names() {
        let dir = TempDir::new("notify");
        let path = dir.path().join("notify");
        let systemd = UnixDatagram::bind(&path).unwrap();
        let mut notifier = for_socket(path.as_os_str(), None);

        notifier.ready();
        assert_eq!(receive(&systemd).as_deref(), Some("READY=1"));

        let before = monotonic_usec();
        notifier.reloading();
        let message = receive(&systemd).unwrap();
        let stamp: u64 = message
            .strip_prefix("RELOADING=1\nMONOTONIC_USEC=")
            .unwrap_or_else(|| panic!("{message}"))
            .parse()
            .unwrap();
        assert!((before..=monotonic_usec()).contains(&stamp), "{stamp}");

        notifier.stopping();
        assert_eq!(receive(&systemd).as_deref(), Some("STOPPING=1"));
        assert_eq!(receive(&systemd), None);
    }

    #[test]
    fn a_socket_in_the_abstract_namespace_works_too() {
        let name = format!("gamecore-test-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(&name).unwrap();
        let systemd = UnixDatagram::bind_addr(&address).unwrap();
        let mut notifier = for_socket(OsStr::new(&format!("@{name}")), None);
        notifier.ready();
        assert_eq!(receive(&systemd).as_deref(), Some("READY=1"));
    }

    #[test]
    fn outside_systemd_nothing_happens() {
        let mut notifier = Notifier::new(None, Some(OsStr::new("1000000")), None, 1);
        notifier.ready();
        notifier.reloading();
        notifier.stopping();
        notifier.alive(Instant::now());
        assert!(notifier.socket.is_none() && notifier.watchdog.is_none());
        // nobody waits for the daemon, so it may ask the bus before its first scan
        assert!(!notifier.waits());
        assert!(for_socket(OsStr::new("@gamecore-test"), None).waits());

        // an address of a kind this program does not speak is like none
        let odd = Notifier::new(Some(OsStr::new("vsock:2:1234")), None, None, 1);
        assert!(odd.socket.is_none());
        assert!(Notifier::new(Some(OsStr::new("")), None, None, 1)
            .socket
            .is_none());
    }

    #[test]
    fn a_socket_that_is_gone_is_no_reason_to_stop() {
        let dir = TempDir::new("notify-gone");
        let mut notifier = for_socket(dir.path().join("nobody-listens").as_os_str(), None);
        notifier.ready();
        notifier.ready();
        assert!(notifier.failed);
    }

    #[test]
    fn the_watchdog_hears_from_the_daemon_twice_per_interval() {
        let dir = TempDir::new("watchdog");
        let path = dir.path().join("notify");
        let systemd = UnixDatagram::bind(&path).unwrap();
        // 10 s
        let mut notifier = for_socket(path.as_os_str(), Some("10000000"));
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);

        notifier.alive(at(0));
        assert_eq!(receive(&systemd).as_deref(), Some("WATCHDOG=1"));
        // the loop asks every 100 ms; nothing goes out until half the interval has passed
        notifier.alive(at(1));
        notifier.alive(at(4));
        assert_eq!(receive(&systemd), None);
        notifier.alive(at(5));
        assert_eq!(receive(&systemd).as_deref(), Some("WATCHDOG=1"));
        notifier.alive(at(6));
        assert_eq!(receive(&systemd), None);
    }

    #[test]
    fn no_watchdog_message_unless_systemd_watches_this_process() {
        let dir = TempDir::new("watchdog-off");
        let path = dir.path().join("notify");
        let systemd = UnixDatagram::bind(&path).unwrap();
        let socket = Some(path.as_os_str());
        let own = std::process::id();
        let enabled = |usec: Option<&str>, pid: Option<String>| {
            Notifier::new(
                socket,
                usec.map(OsStr::new),
                pid.as_deref().map(OsStr::new),
                own,
            )
            .watchdog
        };

        assert_eq!(enabled(None, None), None);
        assert_eq!(enabled(Some("0"), None), None);
        assert_eq!(enabled(Some("soon"), None), None);
        // the variables were inherited from another process systemd watches
        assert_eq!(enabled(Some("5000000"), Some((own + 1).to_string())), None);
        assert_eq!(
            enabled(Some("5000000"), Some(own.to_string())),
            Some(Duration::from_secs(5))
        );

        let mut quiet = Notifier::new(socket, None, None, own);
        quiet.alive(Instant::now());
        assert_eq!(receive(&systemd), None);
    }
}
