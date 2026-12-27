//! Asking the daemon: every question has a time limit and is asked off the UI thread.
//!
//! The answers come from the daemon's socket (docs/protocol.md). A daemon that has no socket
//! yet is asked through its command line instead (`gamecore status --json`, `gamecore hardware
//! --json`, found through `PATH`) and its configuration file is read directly; then nothing
//! can be changed from here.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::bench::Local;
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

/// How often everything is asked while nothing is announced; in between only the status is,
/// which has the values that change by themselves.
const ALL_EVERY: Duration = Duration::from_secs(10);

/// How old the advice may be: it is a program of its own to start, and hardly ever changes.
const ADVICE_EVERY: Duration = Duration::from_secs(60);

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
    /// The games recognised once by a real start (`games.seen`); empty where the daemon does
    /// not know the method.
    pub seen: Vec<protocol::SeenGame>,
    /// The declarative file, for the settings that are not profiles.
    pub config: ConfigFile,
    pub config_path: PathBuf,
    /// The user's own files the Benchmark page shows: MangoHud's configuration and the
    /// results of `gamecore measure`. Read only with the build feature `measure`.
    pub bench: Local,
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
    /// The last snapshot, and when everything in it was asked.
    last: Option<(Instant, Snapshot)>,
    /// When the advice of the last snapshot was asked.
    advised: Option<Instant>,
}

impl Source {
    /// Ask everything. Takes at most a little more than two time limits.
    pub fn fetch(&self, session: &mut Session) -> Snapshot {
        session.advised = None;
        self.fetch_all(session)
    }

    /// Ask what may have changed by itself: the status, and everything else once it is
    /// `ALL_EVERY` old or the status says that something happened.
    pub fn look(&self, session: &mut Session) -> Snapshot {
        if let Some(snapshot) = self.fetch_status(session) {
            return snapshot;
        }
        self.fetch_all(session)
    }

    /// The last snapshot with the status of now; None where that is not enough.
    fn fetch_status(&self, session: &mut Session) -> Option<Snapshot> {
        let (asked, last) = session.last.as_mut()?;
        let Daemon::Running(before) = &last.daemon else {
            return None;
        };
        if asked.elapsed() >= ALL_EVERY {
            return None;
        }
        let client = session.client.as_mut()?;
        // the same daemon with the same configuration, and the same games
        let hello: Hello = client.ask("hello", Value::Null).ok()?;
        if last.hello.as_ref() != Some(&hello) {
            return None;
        }
        let status: Status = client.ask("status", Value::Null).ok()?;
        let keys = |status: &Status| -> Vec<String> {
            status.games.iter().map(|game| game.key.clone()).collect()
        };
        if keys(&status) != keys(before) {
            return None;
        }
        last.daemon = Daemon::Running(status);
        Some(last.clone())
    }

    fn fetch_all(&self, session: &mut Session) -> Snapshot {
        let mut snapshot = self.fetch_daemon(session);
        let advised = session
            .advised
            .filter(|asked| asked.elapsed() < ADVICE_EVERY);
        snapshot.advice = match (advised, &session.last) {
            (Some(_), Some((_, last))) => last.advice.clone(),
            _ => {
                session.advised = Some(Instant::now());
                self.advice()
            }
        };
        #[cfg(feature = "measure")]
        {
            snapshot.bench = Local::read();
        }
        session.last = Some((Instant::now(), snapshot.clone()));
        snapshot
    }

    fn fetch_daemon(&self, session: &mut Session) -> Snapshot {
        match self.fetch_socket(session) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                session.client = None;
                // a daemon started anew counts its revisions from 1 again
                session.effective = None;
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
        // what a template's list does to the programs running now, and which apps Steam says
        // are no games: asked always, since the latter needs no template
        let list: ProcessList =
            client.ask("processes.list", json!({"games_only": true, "limit": 2000}))?;
        let processes = Some(list.processes);
        // a daemon from before the list of seen games refuses the method: none are shown
        let seen = match client.ask::<protocol::SeenList>("games.seen", Value::Null) {
            Ok(list) => list.games,
            Err(CallError::Refused(_)) => Vec::new(),
            Err(error) => return Err(error),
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
            seen,
            config: read_config(&config_path),
            config_path,
            bench: Local::default(),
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
            seen: Vec::new(),
            config,
            config_path: config_path.to_path_buf(),
            bench: Local::default(),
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

/// What a measurement the window started says while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Measuring {
    /// A line for people (`gamecore measure` prints them on stderr with `--json`).
    Line(String),
    /// It ended: its exit code (None: killed by a signal) and what it printed on stdout.
    Ended { code: Option<i32>, stdout: String },
}

/// A `gamecore measure` the window runs, as the user who plays.
///
/// It has a process group of its own; "Cancel" sends it SIGINT, as Ctrl+C in a terminal
/// would, and the command clears its override and ends. Should the window end without
/// cancelling – closed, crashed, killed – the kernel sends the command SIGTERM
/// (`PR_SET_PDEATHSIG`), which it treats the same; and the daemon drops an override whose
/// connection is gone anyway.
pub struct Measurement {
    group: libc::pid_t,
    /// The command has ended: its process group is not to be signalled any more.
    ended: Arc<AtomicBool>,
    pub events: async_channel::Receiver<Measuring>,
}

/// How long a stopped measurement may take to clear its override before it is killed; the
/// daemon then drops the override with the connection.
const STOP_GRACE: Duration = Duration::from_secs(15);

impl Measurement {
    pub fn start(
        program: &OsString,
        args: &[String],
        wake: Option<Requests>,
    ) -> Result<Measurement, String> {
        let (sender, events) = async_channel::unbounded();
        let (started, pid) = mpsc::channel::<Result<u32, String>>();
        let (program, args) = (program.clone(), args.to_vec());
        let ended = Arc::new(AtomicBool::new(false));
        let over = ended.clone();
        // The thread that starts the command lives until the command ends: the signal on the
        // death of the parent goes with the thread that forked.
        thread::Builder::new()
            .name("gamecore-measure".into())
            .spawn(move || {
                let mut command = Command::new(&program);
                command
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .process_group(0);
                // SAFETY: prctl(2) is async-signal-safe and touches no memory of the parent.
                unsafe {
                    command.pre_exec(|| {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        // a window started with these ignored (a background job of a script)
                        // must not pass that on: Cancel has to reach the command
                        libc::signal(libc::SIGINT, libc::SIG_DFL);
                        libc::signal(libc::SIGTERM, libc::SIG_DFL);
                        Ok(())
                    });
                }
                let mut child = match command.spawn() {
                    Ok(child) => child,
                    Err(error) => {
                        let _ = started.send(Err(match error.kind() {
                            std::io::ErrorKind::NotFound => {
                                "the gamecore program is not installed".to_string()
                            }
                            _ => error.to_string(),
                        }));
                        return;
                    }
                };
                let _ = started.send(Ok(child.id()));
                let stdout = collect(child.stdout.take());
                // The lines are read by a thread of their own, and the end is the end of the
                // command: something it started could keep its stderr open after it ended,
                // and that must not keep the window waiting.
                let (read, finished) = mpsc::channel::<()>();
                if let Some(stderr) = child.stderr.take() {
                    let lines = sender.clone();
                    thread::spawn(move || {
                        for line in BufReader::new(stderr).lines() {
                            let Ok(line) = line else { break };
                            let _ = lines.send_blocking(Measuring::Line(line));
                        }
                        let _ = read.send(());
                    });
                }
                let code = child.wait().ok().and_then(|status| status.code());
                over.store(true, Ordering::SeqCst);
                // Nothing of the measurement outlives it, and nothing it left behind holds its
                // output open.
                // SAFETY: kill(2) on the process group the command led; no memory involved.
                unsafe {
                    libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                }
                // what it printed last arrives within moments
                let _ = finished.recv_timeout(Duration::from_secs(2));
                let stdout = stdout
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or_default();
                let _ = sender.send_blocking(Measuring::Ended { code, stdout });
                if let Some(wake) = wake {
                    wake.everything();
                }
            })
            .map_err(|error| error.to_string())?;
        let pid = pid
            .recv()
            .map_err(|_| "the measurement did not start".to_string())??;
        Ok(Measurement {
            group: pid as libc::pid_t,
            ended,
            events,
        })
    }

    /// Stop it as Ctrl+C would: the command clears its override and saves nothing.
    /// One that does not end within `STOP_GRACE` is killed.
    pub fn stop(&self) {
        let signal = |signal| {
            // SAFETY: kill(2) on the process group the command was started in.
            unsafe {
                libc::kill(-self.group, signal);
            }
        };
        if self.ended.load(Ordering::SeqCst) {
            return;
        }
        signal(libc::SIGINT);
        let (group, ended) = (self.group, self.ended.clone());
        let _ = thread::Builder::new()
            .name("gamecore-measure-stop".into())
            .spawn(move || {
                thread::sleep(STOP_GRACE);
                if !ended.load(Ordering::SeqCst) {
                    // SAFETY: as above.
                    unsafe {
                        libc::kill(-group, libc::SIGKILL);
                    }
                }
            });
    }
}

/// A call the window wants made, and where its answer goes.
type Call = (
    String,
    Value,
    async_channel::Sender<Result<Value, CallError>>,
);

/// The way to ask for a snapshot, from any thread.
#[derive(Clone)]
pub struct Requests {
    queue: mpsc::SyncSender<()>,
    /// Something happened: the next answer has to hold everything. Beside the queue and not in
    /// it, since a request is dropped while another one waits.
    everything: Arc<AtomicBool>,
}

impl Requests {
    /// Ask for everything. False: nobody answers any more.
    fn everything(&self) -> bool {
        self.everything.store(true, Ordering::Release);
        self.look()
    }

    /// Ask for what may have changed by itself.
    fn look(&self) -> bool {
        !matches!(
            self.queue.try_send(()),
            Err(mpsc::TrySendError::Disconnected(()))
        )
    }
}

/// The threads that talk to the daemon, and the way their answers reach the UI.
///
/// `ask` never blocks: while a question is still open, another request is dropped, so a daemon
/// that does not answer cannot pile up questions.
pub struct Worker {
    requests: Requests,
    program: OsString,
    timeout: Duration,
    calls: mpsc::Sender<Call>,
    pub answers: async_channel::Receiver<Snapshot>,
}

impl Worker {
    pub fn start(source: Source) -> Worker {
        let (program, timeout) = (source.program.clone(), source.timeout);
        let (sending, queue) = mpsc::sync_channel::<()>(1);
        let requests = Requests {
            queue: sending,
            everything: Arc::new(AtomicBool::new(true)),
        };
        let everything = requests.everything.clone();
        let (sender, answers) = async_channel::unbounded();
        let asked = source.clone();
        thread::Builder::new()
            .name("gamecore-ask".into())
            .spawn(move || {
                let mut session = Session::default();
                for () in queue {
                    let snapshot = if everything.swap(false, Ordering::AcqRel) {
                        asked.fetch(&mut session)
                    } else {
                        asked.look(&mut session)
                    };
                    if sender.send_blocking(snapshot).is_err() {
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
                                && !wake.everything()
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
                    wake.everything();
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

    /// Ask everything: something happened, or somebody wants to see it as it is now.
    pub fn ask(&self) {
        self.requests.everything();
    }

    /// Ask again because time went by: the status, and the rest now and then.
    pub fn look(&self) {
        self.requests.look();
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
                wake.everything();
            });
        if spawned.is_err() {
            let (reply, answer) = async_channel::bounded(1);
            let _ = reply.try_send(Err("cannot start a thread".to_string()));
            return answer;
        }
        answer
    }

    /// Start `gamecore measure` with these arguments; the window is asked again when it ends.
    pub fn measure(&self, args: &[String]) -> Result<Measurement, String> {
        Measurement::start(&self.program, args, Some(self.requests.clone()))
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

    fn events_until_the_end(measurement: &Measurement) -> (Vec<String>, Option<i32>, String) {
        let mut lines = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match measurement.events.recv_blocking() {
                Ok(Measuring::Line(line)) => lines.push(line),
                Ok(Measuring::Ended { code, stdout }) => return (lines, code, stdout),
                Err(_) => break,
            }
        }
        panic!("the measurement did not end: {lines:?}");
    }

    fn sh(script: &str) -> Measurement {
        Measurement::start(&"sh".into(), &["-c".to_string(), script.to_string()], None).unwrap()
    }

    #[test]
    fn a_measurement_s_lines_come_one_by_one_and_its_result_at_the_end() {
        let started = Instant::now();
        // a child that keeps stderr open must not keep the window waiting
        let measurement = sh("echo one >&2; echo two >&2; sleep 30 & echo '{\"a\":1}'; exit 3");
        let (lines, code, stdout) = events_until_the_end(&measurement);
        assert_eq!(lines, ["one", "two"]);
        assert_eq!(code, Some(3));
        assert_eq!(stdout.trim(), "{\"a\":1}");
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_measurement_is_stopped_as_ctrl_c_would() {
        let measurement = sh("trap 'echo stopped >&2; exit 130' INT; echo waiting >&2; \
                              while :; do sleep 0.1; done");
        assert_eq!(
            measurement.events.recv_blocking(),
            Ok(Measuring::Line("waiting".to_string()))
        );
        measurement.stop();
        let (lines, code, _) = events_until_the_end(&measurement);
        assert_eq!(lines, ["stopped"]);
        assert_eq!(code, Some(130));
        assert!(
            Measurement::start(&"/nonexistent/gamecore".into(), &[], None)
                .err()
                .unwrap()
                .contains("not installed")
        );
    }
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
