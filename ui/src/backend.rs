//! Asking the daemon: every question has a time limit and is asked off the UI thread.
//!
//! The answers come from the daemon's socket (docs/protocol.md). A daemon that has no socket
//! yet is asked through its command line instead (`gamecore status --json`, `gamecore hardware
//! --json`, found through `PATH`) and its configuration file is read directly; then nothing
//! can be changed from here.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::Config;
use crate::model::{Advice, Hardware, Status};
use crate::protocol::{
    self, CallError, Client, Effective, Hello, Kind, Process, ProcessList, ProfileList, SourceFile,
    Sources, PROTOCOLS,
};

/// Where the daemon keeps its status unless systemd says otherwise.
pub const DEFAULT_RUNTIME_DIR: &str = "/run/gamecore";
pub const DEFAULT_CONFIG: &str = "/etc/gamecore/config.toml";
pub const PROGRAM: &str = "gamecore";

/// What a snapshot says about the advice before it was asked.
const NOT_ASKED: &str = "not asked yet";

/// More than this is not an answer of the daemon.
const OUTPUT_LIMIT: u64 = 4 << 20;

/// What the daemon said when asked for its status.
#[derive(Debug, Clone, PartialEq)]
pub enum Daemon {
    Running(Status),
    /// There is no status: the service is not running.
    NotRunning,
    /// The `gamecore` program is not on `PATH`.
    NotInstalled,
    /// No answer within the time limit.
    NoAnswer {
        seconds: f64,
    },
    /// An answer this program cannot use; the text says what was wrong.
    Broken(String),
}

/// The configuration file as it could be read.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigFile {
    /// Boxed: a configuration is much larger than the other two.
    Read(Box<Config>),
    /// No file: the daemon runs with its defaults.
    Missing,
    Broken(String),
}

/// Everything the window shows, asked at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub daemon: Daemon,
    pub hardware: Result<Hardware, String>,
    /// `gamecore advice --json`, run by this program as the user who plays, whether the daemon
    /// runs or not.
    pub advice: Result<Advice, String>,
    /// Who answered on the socket. None: there is no socket; what is shown was read through
    /// the command line and from the file, and nothing can be changed.
    pub hello: Option<Hello>,
    /// The profiles of both layers; Err: they could not be read.
    pub profiles: Result<ProfileList, String>,
    /// What each game profile comes to after merging, by key. Only the socket says.
    pub effective: BTreeMap<String, Effective>,
    /// The programs running now that the configuration makes game candidates or takes out,
    /// each with the profile that decided. Asked only while a template is in use.
    pub processes: Option<Vec<Process>>,
    /// The declarative file, for the settings that are not profiles.
    pub config: ConfigFile,
    pub config_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunError {
    NotFound,
    Timeout,
    Other(String),
}

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Run a program and wait for it, but never longer than `timeout`.
///
/// The program gets a process group of its own, and the whole group is killed when the time is
/// up: a script that started something else must not keep this call waiting either.
pub fn run(program: &OsString, args: &[&str], timeout: Duration) -> Result<Output, RunError> {
    let deadline = Instant::now() + timeout;
    let mut attempts = 0;
    let mut child = loop {
        let spawned = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn();
        match spawned {
            Ok(child) => break child,
            // The program is being written right now (an update, or a process that was forked
            // while the file was open for writing): that passes within moments.
            Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) && attempts < 20 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(RunError::NotFound)
            }
            Err(error) => return Err(RunError::Other(error.to_string())),
        }
    };
    let group = child.id() as libc::pid_t;
    let kill_group = || {
        // SAFETY: kill(2) on the process group created above; no memory is involved.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    };

    // The pipes are read by threads of their own: a pipe that somebody keeps open must not
    // hold up the caller.
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                kill_group();
                return Err(RunError::Other(error.to_string()));
            }
        }
        if Instant::now() >= deadline {
            kill_group();
            let _ = child.wait();
            return Err(RunError::Timeout);
        }
        thread::sleep(Duration::from_millis(5));
    };
    let remaining = |deadline: Instant| deadline.saturating_duration_since(Instant::now());
    let (Ok(stdout), Ok(stderr)) = (
        stdout.recv_timeout(remaining(deadline)),
        stderr.recv_timeout(remaining(deadline)),
    ) else {
        // the program ended, but something it started still holds its output open
        kill_group();
        return Err(RunError::Timeout);
    };
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn collect(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(OUTPUT_LIMIT).read_to_end(&mut bytes);
        }
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

/// Where to ask. The defaults are the standard places; tests point it elsewhere.
#[derive(Debug, Clone)]
pub struct Source {
    /// The daemon's socket.
    pub socket: PathBuf,
    /// The daemon's command line program, looked up on `PATH`; asked when there is no socket.
    pub program: OsString,
    pub config_path: PathBuf,
    /// The daemon's runtime directory, with `status.json` while it runs.
    pub runtime_dir: PathBuf,
    pub timeout: Duration,
}

impl Default for Source {
    fn default() -> Source {
        let runtime_dir = runtime_dir(std::env::var("RUNTIME_DIRECTORY").ok().as_deref());
        Source {
            socket: runtime_dir.join("gamecore.sock"),
            program: PROGRAM.into(),
            config_path: DEFAULT_CONFIG.into(),
            runtime_dir,
            timeout: Duration::from_secs(3),
        }
    }
}

/// The daemon's runtime directory, found the way `gamecore status` finds it: systemd's
/// `RUNTIME_DIRECTORY` (it may list several, colon-separated), else the standard place.
pub fn runtime_dir(from_environment: Option<&str>) -> PathBuf {
    from_environment
        .and_then(|dirs| dirs.split(':').next())
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_RUNTIME_DIR), PathBuf::from)
}

/// What the socket was asked, kept between two questions.
#[derive(Default)]
pub struct Session {
    client: Option<Client>,
    /// The merged profiles of the games, and the revision they were asked at.
    effective: Option<(u64, BTreeMap<String, Effective>)>,
}

impl Source {
    /// Ask everything. Takes at most a little more than two time limits.
    pub fn fetch(&self, session: &mut Session) -> Snapshot {
        let mut snapshot = self.fetch_daemon(session);
        snapshot.advice = self.advice();
        snapshot
    }

    fn fetch_daemon(&self, session: &mut Session) -> Snapshot {
        match self.fetch_socket(session) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                session.client = None;
                match error {
                    CallError::NotRunning => self.fetch_command_line(),
                    CallError::Timeout => self.without_daemon(Daemon::NoAnswer {
                        seconds: self.timeout.as_secs_f64(),
                    }),
                    error => self.without_daemon(Daemon::Broken(error.text())),
                }
            }
        }
    }

    fn fetch_socket(&self, session: &mut Session) -> Result<Snapshot, CallError> {
        if session.client.is_none() {
            session.client = Some(Client::connect(&self.socket, self.timeout)?);
        }
        let Some(client) = session.client.as_mut() else {
            return Err(CallError::NotRunning);
        };
        let hello: Hello = client.ask("hello", Value::Null)?;
        if !PROTOCOLS.contains(&hello.protocol) {
            return Err(CallError::Broken(format!(
                "it speaks version {} of its protocol, this program understands versions {} to {}",
                hello.protocol,
                PROTOCOLS.start(),
                PROTOCOLS.end()
            )));
        }
        let status: Status = client.ask("status", Value::Null)?;
        let hardware: Hardware = client.ask("hardware", Value::Null)?;
        // which regex profiles come from a template: the daemon says it, or this program sees it
        let profiles = client
            .ask::<ProfileList>("profiles.list", Value::Null)?
            .with_templates();
        let effective = match &session.effective {
            Some((revision, effective)) if *revision == profiles.revision => effective.clone(),
            _ => {
                let mut effective = BTreeMap::new();
                for profile in &profiles.profiles {
                    if let (Kind::Game, false, Some(key)) =
                        (profile.kind, profile.shadowed, &profile.key)
                    {
                        let answer: Effective =
                            client.ask("profiles.effective", json!({"key": key}))?;
                        effective.insert(key.clone(), answer);
                    }
                }
                session.effective = Some((profiles.revision, effective.clone()));
                effective
            }
        };
        // what a template's list does to the programs running now
        let processes = if profiles
            .profiles
            .iter()
            .any(|profile| !profile.shadowed && profile.template.is_some())
        {
            let list: ProcessList =
                client.ask("processes.list", json!({"games_only": true, "limit": 2000}))?;
            Some(list.processes)
        } else {
            None
        };
        let config_path = if profiles.sources.config.path.is_empty() {
            self.config_path.clone()
        } else {
            PathBuf::from(&profiles.sources.config.path)
        };
        Ok(Snapshot {
            daemon: Daemon::Running(status),
            hardware: Ok(hardware),
            advice: Err(NOT_ASKED.to_string()),
            hello: Some(hello),
            profiles: Ok(profiles),
            effective,
            processes,
            config: read_config(&config_path),
            config_path,
        })
    }

    /// No socket: the daemon is older than its socket, or it is not running.
    fn fetch_command_line(&self) -> Snapshot {
        Snapshot {
            hardware: self.hardware(),
            ..self.without_daemon(self.daemon())
        }
    }

    /// What can be shown without the daemon's help: the declarative file.
    fn without_daemon(&self, daemon: Daemon) -> Snapshot {
        Snapshot::without_socket(
            daemon,
            Err("GameCore did not say".to_string()),
            read_config(&self.config_path),
            &self.config_path,
        )
    }

    fn daemon(&self) -> Daemon {
        let output = match run(&self.program, &["status", "--json"], self.timeout) {
            Ok(output) => output,
            Err(RunError::NotFound) => return Daemon::NotInstalled,
            Err(RunError::Timeout) => {
                return Daemon::NoAnswer {
                    seconds: self.timeout.as_secs_f64(),
                }
            }
            Err(RunError::Other(error)) => return Daemon::Broken(error),
        };
        if !output.status.success() {
            // `gamecore status` fails when there is no status file, and when it cannot read it
            return if self.runtime_dir.join("status.json").exists() {
                Daemon::Broken(first_line(&output.stderr))
            } else {
                Daemon::NotRunning
            };
        }
        match serde_json::from_str(&output.stdout) {
            Ok(status) => Daemon::Running(status),
            Err(error) => Daemon::Broken(format!(
                "unexpected answer to 'gamecore status --json': {error}"
            )),
        }
    }

    /// The advice for the user who runs this window. It needs no daemon: the checks only read
    /// the machine.
    fn advice(&self) -> Result<Advice, String> {
        let output = command_output(&self.program, &["advice", "--json"], self.timeout)?;
        serde_json::from_str(&output)
            .map_err(|error| format!("unexpected answer to 'gamecore advice --json': {error}"))
    }

    fn hardware(&self) -> Result<Hardware, String> {
        let output = run(&self.program, &["hardware", "--json"], self.timeout).map_err(
            |error| match error {
                RunError::NotFound => "the gamecore program is not installed".to_string(),
                RunError::Timeout => "no answer from 'gamecore hardware --json'".to_string(),
                RunError::Other(error) => error,
            },
        )?;
        if !output.status.success() {
            return Err(first_line(&output.stderr));
        }
        serde_json::from_str(&output.stdout)
            .map_err(|error| format!("unexpected answer to 'gamecore hardware --json': {error}"))
    }
}

/// What a command printed on success; on failure the first line of its errors.
pub fn command_output(
    program: &OsString,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let output = run(program, args, timeout).map_err(|error| match error {
        RunError::NotFound => "the gamecore program is not installed".to_string(),
        RunError::Timeout => format!("no answer from 'gamecore {}'", args.join(" ")),
        RunError::Other(error) => error,
    })?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(first_line(&output.stderr))
    }
}

pub fn read_config(path: &Path) -> ConfigFile {
    match std::fs::read_to_string(path) {
        Ok(text) => match Config::parse(&text) {
            Ok(config) => ConfigFile::Read(Box::new(config)),
            Err(error) => ConfigFile::Broken(error),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ConfigFile::Missing,
        Err(error) => ConfigFile::Broken(error.to_string()),
    }
}

impl Snapshot {
    /// What a daemon without socket and its declarative file make up.
    pub fn without_socket(
        daemon: Daemon,
        hardware: Result<Hardware, String>,
        config: ConfigFile,
        config_path: &Path,
    ) -> Snapshot {
        Snapshot {
            daemon,
            hardware,
            advice: Err(NOT_ASKED.to_string()),
            hello: None,
            profiles: profiles_of_file(&config, config_path),
            effective: BTreeMap::new(),
            processes: None,
            config,
            config_path: config_path.to_path_buf(),
        }
    }
}

/// The profiles of the declarative file, in the form the socket lists them: one layer,
/// nothing overridden.
fn profiles_of_file(config: &ConfigFile, path: &Path) -> Result<ProfileList, String> {
    let (config, present) = match config {
        ConfigFile::Read(config) => (config.as_ref().clone(), true),
        ConfigFile::Missing => (Config::parse("").map_err(|error| error.to_string())?, false),
        ConfigFile::Broken(error) => return Err(error.clone()),
    };
    let mut profiles = protocol::profiles_of(&config, protocol::Source::Config);
    let regex_order: Vec<String> = config
        .regex_in_order()
        .iter()
        .map(|profile| profile.name.clone())
        .collect();
    for profile in profiles.iter_mut().filter(|p| p.kind == Kind::Regex) {
        profile.order = regex_order
            .iter()
            .position(|name| Some(name) == profile.name.as_ref())
            .map(|place| place as u32 + 1);
    }
    Ok(ProfileList {
        revision: 0,
        version: config.version,
        sources: Sources {
            config: SourceFile {
                path: path.display().to_string(),
                present,
                error: None,
            },
            state: SourceFile::default(),
        },
        builtin: None,
        profiles,
        regex_order,
        templates: None,
        free: crate::free::of_config(&config),
    }
    .with_templates())
}

/// The first line of an error message, without the program's own name in front.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let line = line.strip_prefix("gamecore: ").unwrap_or(line);
    if line.is_empty() {
        "the gamecore program failed without a message".to_string()
    } else {
        line.to_string()
    }
}

/// A call the window wants made, and where its answer goes.
type Call = (
    String,
    Value,
    async_channel::Sender<Result<Value, CallError>>,
);

/// The threads that talk to the daemon, and the way their answers reach the UI.
///
/// `ask` never blocks: while a question is still open, another request is dropped, so a daemon
/// that does not answer cannot pile up questions.
pub struct Worker {
    requests: mpsc::SyncSender<()>,
    program: OsString,
    timeout: Duration,
    calls: mpsc::Sender<Call>,
    pub answers: async_channel::Receiver<Snapshot>,
}

impl Worker {
    pub fn start(source: Source) -> Worker {
        let (program, timeout) = (source.program.clone(), source.timeout);
        let (requests, queue) = mpsc::sync_channel::<()>(1);
        let (sender, answers) = async_channel::unbounded();
        let asked = source.clone();
        thread::Builder::new()
            .name("gamecore-ask".into())
            .spawn(move || {
                let mut session = Session::default();
                for () in queue {
                    if sender.send_blocking(asked.fetch(&mut session)).is_err() {
                        break;
                    }
                }
            })
            .expect("cannot start a thread");

        // What the daemon announces (a game started, the configuration changed) asks at once.
        let (listened, wake) = (source.clone(), requests.clone());
        thread::Builder::new()
            .name("gamecore-events".into())
            .spawn(move || loop {
                let followed =
                    Client::connect(&listened.socket, listened.timeout).and_then(|mut client| {
                        client.call("subscribe", Value::Null)?;
                        loop {
                            if client.next_event(Duration::from_secs(30))?.is_some()
                                && matches!(
                                    wake.try_send(()),
                                    Err(mpsc::TrySendError::Disconnected(()))
                                )
                            {
                                return Ok(());
                            }
                        }
                    });
                if followed.is_ok() {
                    break;
                }
                thread::sleep(Duration::from_secs(2));
            })
            .expect("cannot start a thread");

        let (calls, wanted) = mpsc::channel::<Call>();
        let wake = requests.clone();
        thread::Builder::new()
            .name("gamecore-call".into())
            .spawn(move || {
                for (method, params, reply) in wanted {
                    let answer = Client::connect(&source.socket, source.timeout)
                        .and_then(|mut client| client.call(&method, params));
                    let _ = reply.send_blocking(answer);
                    // whatever was changed should show at once
                    let _ = wake.try_send(());
                }
            })
            .expect("cannot start a thread");
        Worker {
            requests,
            program,
            timeout,
            calls,
            answers,
        }
    }

    pub fn ask(&self) {
        let _ = self.requests.try_send(());
    }

    /// Run the `gamecore` program with these arguments, as this user, in a thread of its own.
    /// The answer is what it printed, or why it failed; the window is asked again afterwards.
    pub fn command(&self, args: &[&str]) -> async_channel::Receiver<Result<String, String>> {
        let (reply, answer) = async_channel::bounded(1);
        let (program, timeout, wake) = (self.program.clone(), self.timeout, self.requests.clone());
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let spawned = thread::Builder::new()
            .name("gamecore-command".into())
            .spawn(move || {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                let _ = reply.send_blocking(command_output(&program, &args, timeout));
                let _ = wake.try_send(());
            });
        if spawned.is_err() {
            let (reply, answer) = async_channel::bounded(1);
            let _ = reply.try_send(Err("cannot start a thread".to_string()));
            return answer;
        }
        answer
    }

    /// Call a method of the daemon. The answer arrives on the returned channel; the caller
    /// awaits it and never blocks.
    pub fn call(
        &self,
        method: &str,
        params: Value,
    ) -> async_channel::Receiver<Result<Value, CallError>> {
        let (reply, answer) = async_channel::bounded(1);
        if self
            .calls
            .send((method.to_string(), params, reply.clone()))
            .is_err()
        {
            let _ = reply.try_send(Err(CallError::Broken("the window is closing".to_string())));
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    /// A directory with a `gamecore` script in it, removed when dropped.
    pub struct Fake {
        pub dir: PathBuf,
    }

    impl Fake {
        pub fn new(name: &str, script: &str) -> Fake {
            let dir =
                std::env::temp_dir().join(format!("gamecore-ui-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let program = dir.join("gamecore");
            fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            Fake { dir }
        }

        pub fn source(&self) -> Source {
            Source {
                socket: self.dir.join("gamecore.sock"),
                program: self.dir.join("gamecore").into(),
                config_path: self.dir.join("config.toml"),
                runtime_dir: self.dir.clone(),
                timeout: Duration::from_millis(400),
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const IDLE: &str = include_str!("../tests/fixtures/status-idle.json");
    const HARDWARE: &str = include_str!("../tests/fixtures/hardware-9950x3d.json");

    /// A script that answers `status` and `hardware` from files next to it.
    const ANSWERS_FROM_FILES: &str = r#"dir=$(dirname "$0")
case "$1" in
  status) [ -f "$dir/status.json" ] || { echo "gamecore: no status at $dir/status.json - is the gamecore service running?" >&2; exit 1; }
          cat "$dir/answer-status.json" ;;
  hardware) cat "$dir/answer-hardware.json" ;;
  advice) case "$2" in
            --json) cat "$dir/answer-advice.json" ;;
            *) echo "$*" > "$dir/advice-args"; echo "$3 is hidden" ;;
          esac ;;
esac"#;

    const ADVICE: &str = include_str!("../tests/fixtures/advice-cachyos.json");

    #[test]
    fn a_running_daemon_is_read() {
        let fake = Fake::new("running", ANSWERS_FROM_FILES);
        fs::write(fake.dir.join("status.json"), "{}").unwrap();
        fs::write(fake.dir.join("answer-status.json"), IDLE).unwrap();
        fs::write(fake.dir.join("answer-hardware.json"), HARDWARE).unwrap();
        let snapshot = fake.source().fetch(&mut Session::default());
        let Daemon::Running(status) = &snapshot.daemon else {
            panic!("{:?}", snapshot.daemon);
        };
        assert_eq!(status.settings.len(), 3);
        assert_eq!(snapshot.hardware.unwrap().cpu.logical_cpus, 32);
        assert_eq!(snapshot.config, ConfigFile::Missing);
        // no answer file: the advice says why, the rest is shown all the same
        assert!(snapshot.advice.is_err());
    }

    #[test]
    fn the_advice_is_asked_with_or_without_the_daemon() {
        let fake = Fake::new("advice", ANSWERS_FROM_FILES);
        fs::write(fake.dir.join("answer-advice.json"), ADVICE).unwrap();
        // no status file: the daemon is not running, the advice is there all the same
        let snapshot = fake.source().fetch(&mut Session::default());
        assert_eq!(snapshot.daemon, Daemon::NotRunning);
        let advice = snapshot.advice.unwrap();
        assert_eq!(advice.distribution.family, "arch");
        assert_eq!(advice.tips.len(), 8);
        assert_eq!(advice.tips[0].outcome, crate::model::Outcome::Hint);
        assert!(advice.tips[0].remedy.as_ref().unwrap().copy.is_some());

        fs::write(fake.dir.join("answer-advice.json"), "[1, 2").unwrap();
        let broken = fake.source().fetch(&mut Session::default()).advice;
        assert!(broken
            .unwrap_err()
            .starts_with("unexpected answer to 'gamecore advice --json'"));
    }

    #[test]
    fn a_command_runs_in_its_own_thread_and_asks_again() {
        let fake = Fake::new("command", ANSWERS_FROM_FILES);
        let worker = Worker::start(fake.source());
        let answer = worker
            .command(&["advice", "hide", "ntsync"])
            .recv_blocking()
            .unwrap();
        assert_eq!(answer.unwrap(), "ntsync is hidden\n");
        assert_eq!(
            fs::read_to_string(fake.dir.join("advice-args")).unwrap(),
            "advice hide ntsync\n"
        );
        // and the window is asked again
        assert!(worker.answers.recv_blocking().is_ok());
        let failed = Worker::start(Source {
            program: "/nonexistent/gamecore".into(),
            ..fake.source()
        })
        .command(&["advice", "hide", "ntsync"])
        .recv_blocking()
        .unwrap();
        assert_eq!(failed.unwrap_err(), "the gamecore program is not installed");
    }

    #[test]
    fn no_status_file_means_the_daemon_is_not_running() {
        let fake = Fake::new("stopped", ANSWERS_FROM_FILES);
        assert_eq!(
            fake.source().fetch(&mut Session::default()).daemon,
            Daemon::NotRunning
        );
    }

    #[test]
    fn a_missing_program_is_told_apart_from_a_stopped_daemon() {
        let source = Source {
            program: "/nonexistent/gamecore".into(),
            ..Fake::new("missing", "").source()
        };
        let snapshot = source.fetch(&mut Session::default());
        assert_eq!(snapshot.daemon, Daemon::NotInstalled);
        assert!(snapshot.hardware.is_err());
    }

    #[test]
    fn a_daemon_that_does_not_answer_costs_only_the_time_limit() {
        let fake = Fake::new("hanging", "sleep 600");
        let started = Instant::now();
        let snapshot = fake.source().fetch(&mut Session::default());
        assert!(matches!(snapshot.daemon, Daemon::NoAnswer { .. }));
        assert!(snapshot.hardware.is_err());
        // three questions (status, hardware, advice), 400 ms each
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_program_whose_child_keeps_the_output_open_does_not_hold_us_up() {
        // the script itself ends at once, its background child keeps stdout open
        let fake = Fake::new("orphan", "sleep 600 &\nexit 0");
        let started = Instant::now();
        let result = run(
            &fake.source().program,
            &["status"],
            Duration::from_millis(400),
        );
        assert_eq!(result.unwrap_err(), RunError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn an_answer_that_is_not_json_is_reported_not_shown() {
        let fake = Fake::new("garbage", "echo 'not json'");
        let Daemon::Broken(message) = fake.source().fetch(&mut Session::default()).daemon else {
            panic!("expected a broken answer");
        };
        assert!(message.contains("unexpected answer"), "{message}");
    }

    #[test]
    fn a_status_file_the_daemon_cannot_read_is_reported_with_its_message() {
        let fake = Fake::new(
            "badstatus",
            "echo 'gamecore: /run/gamecore/status.json: expected value at line 1' >&2; exit 1",
        );
        fs::write(fake.dir.join("status.json"), "{").unwrap();
        assert_eq!(
            fake.source().fetch(&mut Session::default()).daemon,
            Daemon::Broken("/run/gamecore/status.json: expected value at line 1".to_string())
        );
    }

    #[test]
    fn a_broken_configuration_file_is_reported() {
        let fake = Fake::new("badconfig", "exit 1");
        fs::write(fake.dir.join("config.toml"), "[default").unwrap();
        assert!(matches!(
            read_config(&fake.dir.join("config.toml")),
            ConfigFile::Broken(_)
        ));
        fs::write(fake.dir.join("config.toml"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(
            read_config(&fake.dir.join("config.toml")),
            ConfigFile::Broken(_)
        ));
    }

    #[test]
    fn the_runtime_directory_follows_systemd_and_falls_back_to_the_standard_place() {
        assert_eq!(runtime_dir(None), PathBuf::from("/run/gamecore"));
        assert_eq!(runtime_dir(Some("")), PathBuf::from("/run/gamecore"));
        assert_eq!(runtime_dir(Some("/a:/b")), PathBuf::from("/a"));
    }

    #[test]
    fn the_worker_answers_and_drops_requests_it_cannot_take() {
        let fake = Fake::new("worker", ANSWERS_FROM_FILES);
        let worker = Worker::start(fake.source());
        for _ in 0..50 {
            worker.ask();
        }
        let first = worker.answers.recv_blocking().unwrap();
        assert_eq!(first.daemon, Daemon::NotRunning);
    }
}
