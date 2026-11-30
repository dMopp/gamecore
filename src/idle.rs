//! No screen blanking or locking while a game runs (docs/quiet.md, "No screen blanking while
//! playing"): GameCore holds a logind inhibitor lock of the type `idle` for as long as a game
//! wants it (`inhibit_idle = true`).
//!
//! logind itself does not blank or lock a screen. The lock tells whoever does - the idle
//! service of the session - that the session is not to go idle, and only a service that asks
//! logind honours it. Which one runs is a matter of the user's session, so it is looked at when
//! a game starts to want the inhibitor, and `gamecore hardware` says what it sees right now:
//!
//! | Idle service | Honours logind's `idle` inhibitor | Source |
//! |---|---|---|
//! | systemd-logind, `IdleAction=` | yes: it is logind's own idle handling | logind.conf(5), systemd-inhibit(1) |
//! | hypridle | yes, unless `ignore_systemd_inhibit = true` | Hyprland wiki, hypridle |
//! | KDE Plasma (PowerDevil) | yes, since Plasma 5.21 | powerdevil merge request 30 |
//! | Noctalia | yes: it watches logind's `BlockInhibited` | Noctalia 5.6.0, its log line "logind idle inhibit monitor active" |
//! | swayidle | no: it knows logind only for sleep, lock and the idle hint | swayidle(1) |
//! | GNOME | no: it honours its own inhibitors (gnome-session) | Red Hat bug 1077579 |
//!
//! The lock is held by `systemd-inhibit`, started by the daemon with `cat` as the program to
//! run: `cat` reads from a pipe the daemon holds, so the lock goes with the daemon however it
//! ends, and the next daemon takes it again for the games it takes over. logind lets root take
//! the lock without asking polkit.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::hardware::State;
use crate::knobs::Knob;

/// The name the lock is taken under; `systemd-inhibit --list` shows it.
pub const WHO: &str = "GameCore";
const WHY: &str = "A game is running";

/// The values of the setting: the lock is held, or not.
pub const ON: &str = "on";
pub const OFF: &str = "off";

/// The uid from which on a process belongs to a person (the default of `min_uid`); the
/// greeter of a display manager runs below it.
const PERSON_UID: u32 = 1000;

/// An idle service GameCore knows, by the name of its process (`/proc/<pid>/comm`, which the
/// kernel cuts to 15 characters).
struct Known {
    comms: &'static [&'static str],
    name: &'static str,
    honours: bool,
    /// What to do where it does not honour the lock.
    hint: &'static str,
}

const KNOWN: [Known; 5] = [
    Known {
        comms: &["hypridle"],
        name: "hypridle",
        honours: true,
        hint: "set ignore_systemd_inhibit = false in the general section of hypridle.conf",
    },
    Known {
        comms: &["org_kde_powerde", "powerdevil"],
        name: "KDE Plasma (PowerDevil)",
        honours: true,
        hint: "",
    },
    Known {
        comms: &["noctalia", ".noctalia-wrapp", "noctalia-shell"],
        name: "Noctalia",
        honours: true,
        hint: "",
    },
    Known {
        comms: &["swayidle"],
        name: "swayidle",
        honours: false,
        hint: "swayidle has no setting for it; an idle service that honours the lock \
               (hypridle, for one) does, and a game that asks the compositor itself keeps the \
               screen on with any",
    },
    Known {
        comms: &["gnome-shell"],
        name: "GNOME",
        honours: false,
        hint: "GNOME honours its own inhibitors only; a start command can hold one as the \
               player: gnome-session-inhibit --inhibit idle sleep infinity",
    },
];

/// An idle service found running.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Service {
    pub name: String,
    pub uid: u32,
    pub honours: bool,
    /// Why it does not honour the lock where the program as such would (its configuration).
    pub note: Option<String>,
    pub hint: String,
}

/// The idle services running below `proc` for people (uid 1000 and up). `home`: the home
/// directory of a uid, for the configuration of hypridle.
pub fn services(proc: &Path, home: &dyn Fn(u32) -> Option<PathBuf>) -> Vec<Service> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let dir = proc.join(pid);
        let Ok(meta) = fs::metadata(&dir) else {
            continue;
        };
        if meta.uid() < PERSON_UID {
            continue;
        }
        let Ok(comm) = fs::read_to_string(dir.join("comm")) else {
            continue;
        };
        let Some(known) = KNOWN
            .iter()
            .find(|known| known.comms.contains(&comm.trim()))
        else {
            continue;
        };
        let mut service = Service {
            name: known.name.to_string(),
            uid: meta.uid(),
            honours: known.honours,
            note: None,
            hint: known.hint.to_string(),
        };
        if known.name == "hypridle" && hypridle_ignores(&dir, home(meta.uid())) {
            service.honours = false;
            service.note = Some("ignore_systemd_inhibit = true in its configuration".to_string());
        }
        found.insert(service);
    }
    found.into_iter().collect()
}

/// Does the configuration of the hypridle process `dir` set `ignore_systemd_inhibit`? The file
/// is the one `-c`/`--config` names, else `~/.config/hypr/hypridle.conf`.
fn hypridle_ignores(dir: &Path, home: Option<PathBuf>) -> bool {
    let argv: Vec<String> = fs::read(dir.join("cmdline"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    let named = argv
        .windows(2)
        .find(|pair| pair[0] == "-c" || pair[0] == "--config")
        .map(|pair| PathBuf::from(&pair[1]));
    let Some(path) = named.or_else(|| home.map(|home| home.join(".config/hypr/hypridle.conf")))
    else {
        return false;
    };
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines().any(|line| {
        let line = line.split('#').next().unwrap_or_default();
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        key.trim() == "ignore_systemd_inhibit"
            && matches!(value.trim(), "true" | "yes" | "on" | "1")
    })
}

/// What logind does when a session is idle by itself (`IdleAction=`): None where it does not
/// answer.
pub fn logind_idle_action(bus: &[&str]) -> Option<String> {
    let (program, always) = bus.split_first()?;
    let output = Command::new(program)
        .args(always)
        .args([
            "get-property",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "IdleAction",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    // busctl prints: s "ignore"
    let text = String::from_utf8_lossy(&output.stdout);
    let value = text.trim().strip_prefix("s \"")?.strip_suffix('"')?;
    output.status.success().then(|| value.to_string())
}

/// Does the lock do anything for these services, with logind's own `IdleAction=`? The state,
/// why, and what to do where it does nothing. `logind`: None where it was not asked.
pub fn judge(services: &[Service], idle_action: Option<&str>) -> (State, String, Option<String>) {
    let mut honouring: Vec<String> = services
        .iter()
        .filter(|service| service.honours)
        .map(|service| service.name.clone())
        .collect();
    if let Some(action) = idle_action.filter(|action| *action != "ignore") {
        honouring.push(format!("systemd-logind (IdleAction={action})"));
    }
    honouring.dedup();
    let ignoring: Vec<&Service> = services.iter().filter(|service| !service.honours).collect();
    let mut ignoring_names: Vec<String> = ignoring
        .iter()
        .map(|service| match &service.note {
            Some(note) => format!("{} ({note})", service.name),
            None => service.name.clone(),
        })
        .collect();
    ignoring_names.dedup();
    let hint = {
        let mut hints: Vec<&str> = ignoring
            .iter()
            .map(|service| service.hint.as_str())
            .collect();
        hints.dedup();
        (!hints.is_empty()).then(|| hints.join("; "))
    };
    let (honour, ignore) = (
        if honouring.len() == 1 {
            "honours"
        } else {
            "honour"
        },
        if ignoring_names.len() == 1 {
            "does not"
        } else {
            "do not"
        },
    );
    match (honouring.is_empty(), ignoring_names.is_empty()) {
        (false, true) => (
            State::Applicable,
            format!("{} {honour} logind's idle inhibitor", honouring.join(", ")),
            None,
        ),
        (false, false) => (
            State::Applicable,
            format!(
                "{} {honour} logind's idle inhibitor; {} {ignore}",
                honouring.join(", "),
                ignoring_names.join(", ")
            ),
            hint,
        ),
        (true, false) => (
            State::NoEffect,
            format!(
                "the idle service of the session ignores logind's idle inhibitor: {}",
                ignoring_names.join(", ")
            ),
            hint,
        ),
        (true, true) => (
            State::Applicable,
            "no idle service GameCore knows runs right now (hypridle, swayidle, Noctalia, KDE \
             Plasma, GNOME); the inhibitor is taken, and any service that honours logind's \
             idle inhibitor keeps the screen on"
                .to_string(),
            None,
        ),
    }
}

/// The lock while a game wants it.
pub struct IdleKnob {
    /// `systemd-inhibit` and the arguments it always gets.
    inhibit: Vec<String>,
    /// The program that talks to the system bus.
    bus: Vec<String>,
    proc: PathBuf,
    /// The `systemd-inhibit` that holds the lock, with the pipe its `cat` reads from.
    child: Option<Child>,
    forced: bool,
    /// What `offers` found when a game started to want the lock, kept until none does: the
    /// sessions are looked at once, not on every scan.
    verdict: Option<Result<(), String>>,
}

impl Default for IdleKnob {
    fn default() -> IdleKnob {
        IdleKnob::with_commands(
            &["systemd-inhibit"],
            &["busctl", "--system"],
            "/proc".into(),
        )
    }
}

impl IdleKnob {
    pub fn with_commands(inhibit: &[&str], bus: &[&str], proc: PathBuf) -> IdleKnob {
        IdleKnob {
            inhibit: inhibit.iter().map(|part| part.to_string()).collect(),
            bus: bus.iter().map(|part| part.to_string()).collect(),
            proc,
            child: None,
            forced: false,
            verdict: None,
        }
    }

    fn holding(&mut self) -> bool {
        match &mut self.child {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                _ => {
                    self.child = None;
                    false
                }
            },
            None => false,
        }
    }

    /// Is a lock of GameCore's among logind's? None: logind does not answer.
    fn listed(&self) -> Option<bool> {
        let (program, always) = self.bus.split_first()?;
        let output = Command::new(program)
            .args(always)
            .args([
                "--json=short",
                "call",
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                "ListInhibitors",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        // busctl prints: {"type":"a(ssssuu)","data":[[["idle","GameCore","…","block",0,1234]]]}
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
        let locks = answer.get("data")?.get(0)?.as_array()?;
        Some(locks.iter().any(|lock| {
            let field = |n: usize| lock.get(n).and_then(serde_json::Value::as_str);
            field(0).is_some_and(|what| what.split(':').any(|w| w == "idle"))
                && field(1) == Some(WHO)
                && field(3) == Some("block")
                && lock.get(4).and_then(serde_json::Value::as_u64) == Some(0)
        }))
    }

    fn release(&mut self) {
        if let Some(mut child) = self.child.take() {
            // closing the pipe ends `cat`, and with it systemd-inhibit and the lock
            drop(child.stdin.take());
            let deadline = Instant::now() + Duration::from_secs(2);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for IdleKnob {
    fn drop(&mut self) {
        self.release();
    }
}

impl Knob for IdleKnob {
    fn read(&mut self) -> Option<String> {
        if self.holding() {
            return Some(ON.to_string());
        }
        self.listed()
            .map(|listed| if listed { ON } else { OFF }.to_string())
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        match value {
            ON if self.holding() => Ok(()),
            ON => {
                let (program, always) = self
                    .inhibit
                    .split_first()
                    .ok_or_else(|| io::Error::other("no program to call"))?;
                let mut child = Command::new(program)
                    .args(always)
                    .args([
                        "--what=idle",
                        &format!("--who={WHO}"),
                        &format!("--why={WHY}"),
                        "--mode=block",
                        "cat",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|error| {
                        io::Error::other(format!("{program} cannot be started: {error}"))
                    })?;
                // a refusal of logind ends it at once; otherwise the lock shows up in its list
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if let Ok(Some(status)) = child.try_wait() {
                        let mut said = String::new();
                        if let Some(mut stderr) = child.stderr.take() {
                            let _ = io::Read::read_to_string(&mut stderr, &mut said);
                        }
                        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
                        return Err(io::Error::other(if said.is_empty() {
                            format!("{program} ended with {status}")
                        } else {
                            format!("{program}: {said}")
                        }));
                    }
                    if self.listed() == Some(true) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                self.child = Some(child);
                Ok(())
            }
            OFF => {
                self.release();
                Ok(())
            }
            other => Err(io::Error::other(format!(
                "'{other}' is no value of the idle inhibitor"
            ))),
        }
    }

    /// A lock the idle service of the session ignores does nothing: no effect here. What
    /// runs is looked at when a game starts to want it. Forced, it is taken all the same.
    fn offers(&mut self, value: &str) -> Result<(), String> {
        if value != ON || self.forced {
            return Ok(());
        }
        if let Some(verdict) = &self.verdict {
            return verdict.clone();
        }
        let home = |uid| crate::user::lookup(uid).map(|user| user.home);
        let bus: Vec<&str> = self.bus.iter().map(String::as_str).collect();
        let found = services(&self.proc, &home);
        let (state, reason, hint) = judge(&found, logind_idle_action(&bus).as_deref());
        let verdict = if state == State::NoEffect {
            Err(match hint {
                Some(hint) => format!("no effect here: {reason}; {hint}"),
                None => format!("no effect here: {reason}"),
            })
        } else {
            Ok(())
        };
        self.verdict = Some(verdict.clone());
        verdict
    }

    fn begin(&mut self) {
        self.verdict = None;
    }

    fn end(&mut self) {
        self.verdict = None;
    }

    fn set_forced(&mut self, forced: bool) {
        self.forced = forced;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn process(proc: &Path, pid: u32, comm: &str, argv: &[&str]) {
        let dir = proc.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        fs::write(dir.join("cmdline"), argv.join("\0")).unwrap();
    }

    fn no_home(_: u32) -> Option<PathBuf> {
        None
    }

    #[test]
    fn the_known_idle_services_are_found_by_their_process() {
        let dir = TempDir::new("idle-services");
        let proc = dir.path().join("proc");
        // the test runs as one user; below 1000 nothing counts, as for a greeter
        // SAFETY: getuid has no preconditions.
        let me = unsafe { libc::getuid() };
        process(&proc, 10, "swayidle", &["swayidle", "-w"]);
        process(&proc, 11, ".noctalia-wrapp", &["noctalia"]);
        process(&proc, 12, "bash", &["bash"]);
        let found = services(&proc, &no_home);
        if me < PERSON_UID {
            assert!(found.is_empty());
            return;
        }
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Noctalia", "swayidle"]);
        assert!(found[0].honours && !found[1].honours);
    }

    #[test]
    fn hypridle_honours_the_lock_unless_its_configuration_says_otherwise() {
        let dir = TempDir::new("idle-hypridle");
        let proc = dir.path().join("proc");
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".config/hypr")).unwrap();
        let conf = home.join(".config/hypr/hypridle.conf");
        fs::write(&conf, "general {\n  ignore_dbus_inhibit = true\n}\n").unwrap();
        process(&proc, 20, "hypridle", &["hypridle"]);
        assert!(!hypridle_ignores(&proc.join("20"), Some(home.clone())));
        fs::write(
            &conf,
            "general {\n  # ignore_systemd_inhibit = false\n  ignore_systemd_inhibit = true\n}\n",
        )
        .unwrap();
        assert!(hypridle_ignores(&proc.join("20"), Some(home.clone())));
        // -c names another file
        let other = dir.path().join("other.conf");
        fs::write(&other, "general {\n ignore_systemd_inhibit=false\n}").unwrap();
        process(
            &proc,
            21,
            "hypridle",
            &["hypridle", "-c", other.to_str().unwrap()],
        );
        assert!(!hypridle_ignores(&proc.join("21"), Some(home)));
    }

    fn service(name: &str, honours: bool) -> Service {
        Service {
            name: name.to_string(),
            uid: 1000,
            honours,
            note: None,
            hint: format!("what to do about {name}"),
        }
    }

    #[test]
    fn the_lock_has_no_effect_where_only_services_run_that_ignore_it() {
        let (state, reason, hint) = judge(&[service("swayidle", false)], Some("ignore"));
        assert_eq!(state, State::NoEffect);
        assert!(reason.contains("swayidle"), "{reason}");
        assert_eq!(hint.as_deref(), Some("what to do about swayidle"));
        // logind's own idle action honours it
        let (state, reason, _) = judge(&[service("swayidle", false)], Some("suspend"));
        assert_eq!(state, State::Applicable);
        assert!(reason.contains("IdleAction=suspend") && reason.contains("swayidle does not"));
        let (state, _, hint) = judge(&[service("hypridle", true)], None);
        assert_eq!((state, hint), (State::Applicable, None));
        // nothing known: the lock is taken, the reason says so
        let (state, reason, _) = judge(&[], None);
        assert_eq!(state, State::Applicable);
        assert!(reason.starts_with("no idle service GameCore knows"));
    }

    /// systemd-inhibit and busctl stand-ins: the lock is a file that exists while `cat` runs.
    fn fake(dir: &Path, refuse: bool) -> IdleKnob {
        let lock = dir.join("lock");
        let inhibit = dir.join("systemd-inhibit");
        let body = if refuse {
            "echo 'Failed to inhibit: Access denied' >&2; exit 1".to_string()
        } else {
            format!(
                "echo \"$*\" > '{d}/args'; touch '{l}'; \"$5\"; rm -f '{l}'",
                d = dir.display(),
                l = lock.display()
            )
        };
        fs::write(&inhibit, format!("#!/bin/sh\n{body}\n")).unwrap();
        let bus = dir.join("busctl");
        fs::write(
            &bus,
            format!(
                "#!/bin/sh\nif [ \"$1\" = get-property ]; then echo 's \"ignore\"'; elif [ -e '{l}' ]; then echo '{{\"type\":\"a(ssssuu)\",\"data\":[[[\"idle\",\"GameCore\",\"x\",\"block\",0,1]]]}}'; \
                 else echo '{{\"type\":\"a(ssssuu)\",\"data\":[[[\"sleep\",\"x\",\"y\",\"delay\",1000,2]]]}}'; fi\n",
                l = lock.display()
            ),
        )
        .unwrap();
        for script in [&inhibit, &bus] {
            fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // through /bin/sh: a file just written cannot be started while another thread forks
        IdleKnob::with_commands(
            &["/bin/sh", inhibit.to_str().unwrap()],
            &["/bin/sh", bus.to_str().unwrap()],
            dir.join("proc"),
        )
    }

    #[test]
    fn the_lock_is_held_while_on_and_gone_when_off_or_when_the_knob_goes() {
        let dir = TempDir::new("idle-knob");
        let mut knob = fake(dir.path(), false);
        assert_eq!(knob.read().as_deref(), Some(OFF));
        knob.offers(ON).unwrap();
        knob.write(ON).unwrap();
        assert_eq!(knob.read().as_deref(), Some(ON));
        assert!(dir.path().join("lock").exists());
        let args = fs::read_to_string(dir.path().join("args")).unwrap();
        assert!(
            args.contains("--what=idle --who=GameCore") && args.contains("--mode=block"),
            "{args}"
        );
        // another knob (gamecore status) sees it through logind
        let mut other = fake(dir.path(), false);
        assert_eq!(other.read().as_deref(), Some(ON));
        knob.write(OFF).unwrap();
        let gone = |dir: &Path| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while dir.join("lock").exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            !dir.join("lock").exists()
        };
        assert!(gone(dir.path()));
        assert_eq!(knob.read().as_deref(), Some(OFF));
        knob.write(ON).unwrap();
        drop(knob);
        assert!(gone(dir.path()));
    }

    #[test]
    fn a_refusal_of_logind_is_the_error_of_the_write() {
        let dir = TempDir::new("idle-refused");
        let mut knob = fake(dir.path(), true);
        let error = knob.write(ON).unwrap_err().to_string();
        assert!(error.contains("Access denied"), "{error}");
        assert_eq!(knob.read().as_deref(), Some(OFF));
    }

    #[test]
    fn a_session_that_ignores_the_lock_is_no_effect_here_unless_forced() {
        let dir = TempDir::new("idle-offers");
        // SAFETY: getuid has no preconditions.
        if unsafe { libc::getuid() } < PERSON_UID {
            return;
        }
        let mut knob = fake(dir.path(), false);
        process(&dir.path().join("proc"), 30, "swayidle", &["swayidle"]);
        knob.begin();
        let why = knob.offers(ON).unwrap_err();
        assert!(
            why.starts_with("no effect here") && why.contains("swayidle"),
            "{why}"
        );
        // decided for as long as the wish stands, looked at again for the next one
        process(&dir.path().join("proc"), 31, "hypridle", &["hypridle"]);
        assert!(knob.offers(ON).is_err());
        knob.end();
        knob.begin();
        knob.offers(ON).unwrap();
        fs::remove_dir_all(dir.path().join("proc/31")).unwrap();
        knob.end();
        knob.set_forced(true);
        knob.offers(ON).unwrap();
    }
}
