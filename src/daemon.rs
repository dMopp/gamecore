//! The loop: see which games run, apply what their profiles ask for, put it back afterwards.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{is_appid, Config, Profile, X3dMode};
use crate::knobs::{self, Tuner};
use crate::profile::{Layer, PowerProfile, Resolved, Why};
use crate::seen::{self, Seen, SeenGame};
use crate::steamapps::SteamApps;
#[cfg(feature = "measure")]
use crate::tasks;
use crate::tasks::{CoreSets, GameSetting, GameWish, Tasks};
use crate::watch::{Exits, Watch};
use crate::weight::{GameWeight, Weights, CPU_WEIGHT};
use crate::{log, scanner, script, user};

struct ActiveGame {
    profile: Profile,
    /// Which profiles the game's profile was put together from.
    why: Why,
    /// The regex profile that won for the game's process, by name: once the process is gone
    /// nothing else tells.
    regex: Option<String>,
    label: String,
    pids: Vec<u32>,
    /// When each of `pids` started (`scanner::start_time`), as far as it could be read.
    starts: BTreeMap<u32, u64>,
    uid: u32,
    /// Session variables of the game process when it was first seen; the stop command needs
    /// them after the process is gone.
    env: BTreeMap<String, String>,
    since: u64,
    last_seen: Instant,
    /// The order the games became active in, oldest first; kept across a restart through the
    /// order of `games.json`. The oldest game decides a free setting and the sched_ext
    /// scheduler (`Daemon::wanted`).
    seq: u64,
}

/// What `games.json` keeps of an active game, so that a restarted daemon can take it over. The
/// profile is not part of it: the new daemon takes that from its own configuration. The file
/// lists the games oldest first.
#[derive(Serialize, Deserialize)]
struct SavedGame {
    key: String,
    uid: u32,
    pids: Vec<u32>,
    /// Start time of each pid. With it the next daemon can tell the game's process from another
    /// one that was given the same pid meanwhile.
    #[serde(default)]
    starts: BTreeMap<u32, u64>,
    /// `ActiveGame::regex`; missing in the file of an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    regex: Option<String>,
    since: u64,
    env: BTreeMap<String, String>,
}

/// A start/stop command that was started and has not been collected yet.
struct Running {
    child: Child,
    what: String,
    /// The child is the `systemd-run` call, not the command itself.
    handed_over: bool,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub games: Vec<GameStatus>,
    pub settings: BTreeMap<String, SettingStatus>,
    /// The settings the daemon's configuration forces (`force_settings`), by the name profiles
    /// use. Whoever shows the status needs it to say why a setting without effect is written.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub forced: BTreeSet<String>,
    /// Set while Feral GameMode is in use; GameCore changes no setting then. null otherwise.
    #[serde(default)]
    pub gamemode: Option<GameModeStatus>,
}

/// Feral GameMode is in use: who runs it, what that means, and what the user can do about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameModeStatus {
    /// The users a `gamemoded` process runs for, by name (`uid N` where there is no name).
    pub users: Vec<String>,
    /// The `gamemoded` processes.
    pub pids: Vec<u32>,
    /// Games registered with GameMode. null: GameCore could not ask, and assumes there is one.
    #[serde(default)]
    pub clients: Option<u32>,
    /// Unix time GameCore first saw it.
    pub since: u64,
    /// What this means for GameCore, in one sentence.
    pub message: String,
    /// What the user can do, one step per entry.
    pub advice: Vec<String>,
}

/// What GameCore does while GameMode is in use. GameMode changes some of the same settings
/// (CPU governor, `kernel.split_lock_mitigate`) and puts back what it found; two tools doing
/// that at once take each other's values for the original ones.
///
/// GameCore then changes no setting itself (docs/gamemode.md). Start and stop commands
/// still run, because they are the user's own actions and GameMode has nothing like them.
pub const GAMEMODE_MESSAGE: &str = "GameCore changes no setting while a game is registered with \
     GameMode - for no game, also not for one started without GameMode. Start and stop commands \
     still run.";

/// What a user can do about it, one step per entry. Every statement is backed by GameMode's
/// own README and source (1.8.2) or by the source of the launcher it names; docs/gamemode.md
/// lists where.
pub const GAMEMODE_ADVICE: [&str; 8] = [
    "To keep using GameMode: nothing to do, it looks after its games. GameCore's own settings \
     (the X3D mode, for one) apply again as soon as no game is registered with GameMode.",
    "To let GameCore do it instead: start your games without GameMode.",
    "Steam: remove 'gamemoderun' from the game's launch options.",
    "Lutris: switch off \"Enable Feral GameMode\" (system options, section CPU); it is on by \
     default where GameMode is installed.",
    "Heroic: switch off \"Use GameMode\". Bottles: switch off \"Feral GameMode\" (settings of \
     the bottle, Performance).",
    "Your own scripts and shortcuts: remove 'gamemoderun', and libgamemodeauto from LD_PRELOAD.",
    "A game with built-in GameMode support asks for GameMode by itself; GameMode's README \
     lists the known ones.",
    "Where GameCore cannot ask GameMode (the warning says so), a running gamemoded counts as \
     GameMode in use. It keeps running after the last game; stop it as the user it runs for: \
     systemctl --user stop gamemoded.service",
];

/// How long after GameMode went out of use a setting may still show a late write of it. GameMode
/// puts its values back through helper programs when its last game leaves; a game that ended
/// without unregistering is noticed by a thread of its own, so "no game" can be reported a
/// moment before the values are written.
/// How often ananicy-cpp is looked for, and its rules read, while a game asks for a setting
/// it may set as well.
const ANANICY_LOOK: Duration = Duration::from_secs(60);

const GAMEMODE_SETTLES: Duration = Duration::from_secs(10);

/// GameMode came into use or went out of use with a scan.
#[derive(Debug, PartialEq)]
enum GameModeChange {
    Started,
    Ended,
}

/// Feral GameMode in use, as the scans see it.
struct GameModeSeen {
    /// Each `gamemoded` process as (uid, pid).
    daemons: Vec<(u32, u32)>,
    /// Games registered with them; None: they could not be asked.
    clients: Option<u32>,
    since: u64,
}

impl GameModeSeen {
    fn users(&self) -> Vec<String> {
        let uids: BTreeSet<u32> = self.daemons.iter().map(|(uid, _)| *uid).collect();
        uids.into_iter()
            .map(|uid| user::lookup(uid).map_or_else(|| format!("uid {uid}"), |user| user.name))
            .collect()
    }

    fn pids(&self) -> Vec<u32> {
        self.daemons.iter().map(|(_, pid)| *pid).collect()
    }
}

/// Asks the GameMode daemon of the user `uid` how many games are registered with it. None:
/// that cannot be told.
pub type GameModeProbe = Box<dyn FnMut(u32) -> Option<u32>>;

const GAMEMODE_BUS_NAME: &str = "com.feralinteractive.GameMode";
const GAMEMODE_BUS_PATH: &str = "/com/feralinteractive/GameMode";

/// The command that reads GameMode's `ClientCount` from the session bus of `uid`: a `busctl`
/// call to the bus socket systemd gives every user (`/run/user/<uid>/bus`).
///
/// A session bus lets in its own user and nobody else, root included (tried with dbus-broker
/// and dbus-daemon), so the call has to run as that user:
///
/// * `uid` is this process's own user (a dry run): it runs as it is.
/// * root under systemd (`systemd`): systemd runs it as a transient unit of the user, the way
///   start and stop commands run. The service itself then needs no right to change user.
///   `LogLevelMax` keeps the unit's coming and going out of the journal, `RuntimeMaxSec` keeps
///   a bus that hangs from holding the scan up for long.
/// * root without systemd: the child switches to the user itself.
/// * anyone else cannot ask: None.
///
/// `--auto-start=no` matters: without it the question itself would start a `gamemoded` that
/// is not running (it is asked through `call`, because `busctl get-property` ignores that
/// option).
fn gamemode_query(uid: u32, own_uid: u32, systemd: bool) -> Option<Command> {
    let ask = ["--user", "--auto-start=no", "--timeout=2", "call"]
        .into_iter()
        .chain([GAMEMODE_BUS_NAME, GAMEMODE_BUS_PATH])
        .chain(["org.freedesktop.DBus.Properties", "Get", "ss"])
        .chain([GAMEMODE_BUS_NAME, "ClientCount"]);
    let session = [
        ("XDG_RUNTIME_DIR", format!("/run/user/{uid}")),
        (
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path=/run/user/{uid}/bus"),
        ),
    ];
    let mut command;
    if uid != own_uid && own_uid == 0 && systemd {
        command = Command::new("systemd-run");
        command
            .args(["--quiet", "--collect", "--wait", "--pipe"])
            .arg(format!("--uid={uid}"))
            .args([
                "--property=LogLevelMax=warning",
                "--property=RuntimeMaxSec=5",
            ])
            .arg("--description=GameCore asks whether GameMode is in use")
            .args(
                session
                    .iter()
                    .map(|(name, value)| format!("--setenv={name}={value}")),
            )
            .args(["--", "busctl"])
            .args(ask);
    } else {
        command = Command::new("busctl");
        command
            .args(ask)
            // nothing of the daemon's own environment is the user's business
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .envs(session);
        if uid != own_uid {
            if own_uid != 0 {
                return None;
            }
            // std drops the supplementary groups of root along with the uid
            command.uid(uid).gid(user::lookup(uid)?.gid);
        }
    }
    command.stdin(Stdio::null()).stderr(Stdio::null());
    Some(command)
}

/// What `busctl call … Properties.Get` prints for `ClientCount`: `v i 1`.
fn parse_client_count(output: &str) -> Option<u32> {
    output.trim().strip_prefix("v i ")?.parse().ok()
}

/// The number of games registered with the GameMode daemon of `uid`, read from its session
/// bus. None when the bus or the daemon does not answer.
#[cfg_attr(test, allow(dead_code))]
fn gamemode_clients(uid: u32) -> Option<u32> {
    // SAFETY: geteuid has no preconditions.
    let own_uid = unsafe { libc::geteuid() };
    let output = gamemode_query(uid, own_uid, script::under_systemd())?
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_client_count(&String::from_utf8_lossy(&output.stdout)))?
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct GameStatus {
    pub key: String,
    pub name: String,
    pub pids: Vec<u32>,
    /// Unix time the game was first seen.
    pub since: u64,
    pub profile: String,
    /// The profiles that apply to the game, and for each setting the one that decided it.
    #[serde(default)]
    pub why: Why,
    /// The settings of the game's own threads (`nice`, `io_priority`, `pin_cores`), each
    /// with what GameCore gave them; only those the game asks for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, GameSetting>,
    /// A temporary override through the socket (`overrides.set`) while one holds.
    #[serde(default, rename = "override", skip_serializing_if = "Option::is_none")]
    pub temporary: Option<OverrideStatus>,
}

/// A temporary override of a running game's settings, as the status shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverrideStatus {
    /// The settings it sets, in the JSON form of a profile.
    pub settings: serde_json::Value,
    /// The same in words, `x3d_mode=frequency`.
    pub describe: String,
    /// Who set it.
    pub uid: u32,
    /// Unix times it was set and it runs out at the latest.
    pub since: u64,
    pub until: u64,
}

/// A temporary change of a running game's settings through the socket (`overrides.set`): the
/// settings it names get the values the game's profile would get with it laid on top, and
/// win over every other game. It holds while the connection that set it stays open, the game
/// runs and its time has not run out, and never across a restart of the daemon: it lives in
/// memory only. Then the profiles apply again. Made for `gamecore measure`; without the build
/// feature `measure` nothing sets one, and the table of them stays empty.
#[cfg_attr(not(feature = "measure"), allow(dead_code))]
pub struct Override {
    pub layer: Layer,
    pub status: OverrideStatus,
    /// The connection that set it (`Peer::connection`).
    pub owner: u64,
    pub until: Instant,
}

#[cfg(feature = "measure")]
/// Why an override was not taken.
#[derive(Debug, PartialEq)]
pub enum OverrideRefused {
    /// No game of that key runs.
    NotRunning,
    /// Another connection holds an override for the game, or GameMode is in use.
    Busy(String),
    /// A setting of it is not written on this machine; by setting name, why.
    NotWritten(BTreeMap<String, String>),
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingStatus {
    /// Value at the moment the status is shown; None: this machine does not have the setting.
    /// The daemon does not write it to the status file, where it would go stale as soon as
    /// someone else changes the setting. `read_status` fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Value GameCore wrote; None while no game wants the setting.
    #[serde(default)]
    pub set: Option<String>,
    /// Value that will be restored once no game needs the setting any more.
    pub restore: Option<String>,
    /// A value the running games want that this machine does not offer, and why not.
    /// Nothing is written for it; a remark, not an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<knobs::Skipped>,
    /// Games that want another value than the one set, which belongs to a game that started
    /// before them; their wish waits for that game to end. Only the sched_ext scheduler has
    /// such wishes: it is not switched under a running game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Waiting>,
}

/// A game's wish for a setting that waits for an earlier game to end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub key: String,
    pub name: String,
    /// The value the game wants.
    pub value: String,
}

/// What happened to a game, for whoever follows the daemon through its socket.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The daemon begins to look after a game.
    Started(GameStatus),
    /// A running game got another profile through a new configuration.
    Changed(GameStatus),
    /// The daemon stops looking after a game. `by_configuration`: the configuration no
    /// longer counts it as a game (no stop command); otherwise its processes are gone.
    Ended {
        key: String,
        name: String,
        by_configuration: bool,
    },
}

/// A running game whose profile another configuration would change.
#[derive(Debug, PartialEq)]
pub struct Affected {
    pub key: String,
    pub name: String,
    /// The profile in words, now and under the other configuration. None: no game any more.
    pub before: String,
    pub after: Option<String>,
}

pub struct Daemon {
    config: Config,
    names: BTreeSet<String>,
    steam_ids: BTreeSet<String>,
    /// What Steam calls the apps it starts, from the players' app info caches.
    steam_apps: SteamApps,
    /// The games seen starting (`seen.json`).
    seen: Seen,
    tuner: Tuner,
    /// The settings of the games' own threads.
    tasks: Tasks,
    /// The CPU weight of the games' systemd units.
    weights: Weights,
    /// A running ananicy-cpp, as last looked for, and when that was; `/etc` for its rules.
    ananicy: Option<crate::ananicy::Ananicy>,
    ananicy_looked: Option<Instant>,
    etc: PathBuf,
    /// Where `/sys` is (tests: a tree of their own), for the sched_ext scheduler that runs.
    sys: PathBuf,
    /// The sched_ext scheduler the kernel runs, as found at the start of the scan.
    scx_now: Option<String>,
    /// The processes as the last scan saw them (`watch`), and when that was.
    watch: Watch,
    last_scan: Option<Instant>,
    /// A pidfd for each process of the running games, readable once it is gone.
    exits: Exits,
    proc_root: PathBuf,
    status_file: Option<PathBuf>,
    dry_run: bool,
    active: BTreeMap<String, ActiveGame>,
    children: Vec<Running>,
    /// Text of the status file as last written.
    written_status: Option<String>,
    games_file: Option<PathBuf>,
    /// Text of `games.json` as last written; empty when the file is absent.
    saved_games: String,
    /// The configuration changed: the next scan checks whether every active game still is one.
    review: bool,
    /// The active games were taken over from a previous daemon and not seen by this one yet.
    taken_over: bool,
    /// Feral GameMode is in use (as of the last scan): no setting is changed.
    gamemode: Option<GameModeSeen>,
    gamemode_probe: GameModeProbe,
    /// When GameMode went out of use; for a while after that it may still write settings.
    gamemode_left: Option<Instant>,
    /// What happened to the games since `take_events`; None while nobody collects it.
    events: Option<Vec<Event>>,
    /// `seq` of the next game to become active.
    next_seq: u64,
    /// The waiting wishes already said in the log, as (game, value).
    waiting_said: BTreeSet<(String, String)>,
    /// What was said of each game's settings held back (`held_back`), so that it is said once.
    held_said: BTreeMap<String, BTreeMap<String, knobs::Skipped>>,
    /// Temporary overrides through the socket, by game key.
    overrides: BTreeMap<String, Override>,
}

impl Daemon {
    pub fn new(
        config: Config,
        tuner: Tuner,
        proc_root: PathBuf,
        status_file: Option<PathBuf>,
        dry_run: bool,
    ) -> Daemon {
        let mut tuner = tuner;
        tuner.set_free(config.free_names());
        // the tests never change a real thread
        #[cfg(not(test))]
        let tasks = Tasks::new(proc_root.clone(), None, dry_run);
        #[cfg(test)]
        let tasks = Tasks::with_threads(
            proc_root.clone(),
            Box::new(crate::tasks::Memory::default()),
            None,
            dry_run,
        );
        #[cfg(not(test))]
        let weights = Weights::new(None, dry_run);
        #[cfg(test)]
        let weights = Weights::with_systemd(
            proc_root.clone(),
            proc_root.join("no-cgroup-file-system"),
            Box::new(crate::weight::Memory::default()),
            None,
            dry_run,
        );
        Daemon {
            names: config.process_names(),
            steam_ids: config.steam_ids(),
            // the tests never read a real home directory
            #[cfg(not(test))]
            steam_apps: SteamApps::new(),
            #[cfg(test)]
            steam_apps: SteamApps::none(),
            seen: Seen::in_memory(),
            config,
            tuner,
            tasks,
            weights,
            ananicy: None,
            ananicy_looked: None,
            etc: PathBuf::from("/etc"),
            // beside /proc: /sys, and in a test the tree of its own
            sys: proc_root
                .parent()
                .map_or_else(|| PathBuf::from("/sys"), |root| root.join("sys")),
            scx_now: None,
            watch: Watch::new(proc_root.clone()),
            last_scan: None,
            // a pidfd names a process of the real /proc; a test's tree has none to watch
            exits: Exits::new(proc_root == Path::new("/proc")),
            proc_root,
            status_file,
            dry_run,
            active: BTreeMap::new(),
            children: Vec::new(),
            written_status: None,
            games_file: None,
            saved_games: String::new(),
            review: false,
            taken_over: false,
            gamemode: None,
            // the tests never talk to a real session bus
            #[cfg(not(test))]
            gamemode_probe: Box::new(gamemode_clients),
            #[cfg(test)]
            gamemode_probe: Box::new(|_| None),
            gamemode_left: None,
            events: None,
            next_seq: 0,
            waiting_said: BTreeSet::new(),
            held_said: BTreeMap::new(),
            overrides: BTreeMap::new(),
        }
    }

    /// From now on remember what happens to the games, for `take_events`.
    pub fn record_events(&mut self) {
        self.events.get_or_insert_with(Vec::new);
    }

    /// What happened to the games since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn note(&mut self, event: impl FnOnce() -> Event) {
        if let Some(events) = &mut self.events {
            events.push(event());
        }
    }

    pub fn proc_root(&self) -> &Path {
        &self.proc_root
    }

    /// Profile and reasons of a game the daemon looks after now.
    pub fn active(&self, key: &str) -> Option<(&Profile, &Why)> {
        self.active
            .get(key)
            .filter(|game| !game.profile.ignore)
            .map(|game| (&game.profile, &game.why))
    }

    /// The running games that `config` would give another profile, or drop.
    pub fn preview(&self, config: &Config) -> Vec<Affected> {
        let names = config.process_names();
        let steam_ids = config.steam_ids();
        self.active
            .iter()
            .filter_map(|(key, game)| {
                let hit = game
                    .pids
                    .iter()
                    .filter_map(|pid| scanner::read_proc(&self.proc_root, *pid, config.min_uid))
                    .filter_map(|proc| {
                        scanner::classify(&proc, &names, &steam_ids, config, &self.steam_apps)
                    })
                    .find(|hit| hit.key == *key);
                let running = still_running(&self.proc_root, game);
                let after = match &hit {
                    Some(hit) if hit.ignored => None,
                    // its processes are gone or changed: it ends the usual way
                    None if running => None,
                    hit => Some(
                        config
                            .resolve(key, hit.as_ref().and_then(|hit| hit.regex))
                            .profile,
                    ),
                };
                let changed = after.as_ref() != Some(&game.profile);
                changed.then(|| Affected {
                    key: key.clone(),
                    name: game.label.clone(),
                    before: describe(
                        &game.profile,
                        &self.tuner,
                        &self.tasks,
                        &self.weights,
                        &self.held(&game.profile),
                    ),
                    after: after.map(|profile| {
                        let held = self.held(&profile);
                        describe(&profile, &self.tuner, &self.tasks, &self.weights, &held)
                    }),
                })
            })
            .collect()
    }

    #[cfg(test)]
    fn set_gamemode_probe(&mut self, probe: GameModeProbe) {
        self.gamemode_probe = probe;
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// What Steam calls the apps it starts.
    pub fn steam_apps(&self) -> &SteamApps {
        &self.steam_apps
    }

    /// Keep the list of games seen starting in `path`, beginning with what it holds.
    pub fn keep_seen(&mut self, path: PathBuf) {
        self.seen = Seen::load(path);
    }

    /// The games seen starting, newest first.
    pub fn seen(&self) -> &[SeenGame] {
        self.seen.games()
    }

    /// Forget these games seen starting; returns the keys that were there.
    pub fn forget_seen(&mut self, keys: &[String]) -> Vec<String> {
        self.seen.forget(keys)
    }

    /// For tests: the Steam directories of the players under `homes`.
    #[cfg(test)]
    pub fn set_steam_apps(&mut self, steam_apps: SteamApps) {
        self.steam_apps = steam_apps;
    }

    /// The settings that do nothing on this machine (`Hardware::without_effect`), as found at
    /// start or on reload. The next scan stops writing them, or starts to.
    pub fn leave_alone(&mut self, settings: BTreeSet<String>) {
        self.tasks.leave_alone(&settings);
        self.weights.leave_alone(&settings);
        self.tuner.leave_alone(settings);
    }

    /// Who looks after the settings of the games' threads: one with a state file, made and
    /// recovered before the first scan.
    pub fn set_tasks(&mut self, tasks: Tasks) {
        self.tasks = tasks;
    }

    /// Who looks after the CPU weight of the games' units: one with a state file, made and
    /// recovered before the first scan.
    pub fn set_weights(&mut self, weights: Weights) {
        self.weights = weights;
    }

    /// Where `/etc` is, for the rules of ananicy-cpp (tests).
    #[cfg(test)]
    pub fn set_etc(&mut self, etc: PathBuf) {
        self.etc = etc;
    }

    /// Look for ananicy-cpp and read its rules again, once a minute while a game asks for a
    /// setting it may set as well; it reads them only when it starts, and so does this.
    fn look_for_ananicy(&mut self, now: Instant) {
        let due = self
            .ananicy_looked
            .is_none_or(|last| now.saturating_duration_since(last) >= ANANICY_LOOK);
        if !due {
            return;
        }
        self.ananicy_looked = Some(now);
        let found = crate::ananicy::find(&self.proc_root, &self.etc);
        let before = self.ananicy.as_ref().map(|a| (a.pid, a.rules.len()));
        let after = found.as_ref().map(|a| (a.pid, a.rules.len()));
        if before != after {
            match &found {
                Some(ananicy) => log::info(format!(
                    "{} is running (pid {}, {} in {}): what its rules set for a process of a \
                     game - nice, io_priority, cpu_weight, pin_cores - GameCore leaves to it",
                    ananicy.program,
                    ananicy.pid,
                    crate::ananicy::rules_text(ananicy.rules.len()),
                    ananicy.dir.display()
                )),
                None if before.is_some() => log::info(
                    "ananicy-cpp is not running any more: GameCore sets priorities and cores alone",
                ),
                None => {}
            }
        }
        self.tasks.set_ananicy(found.clone());
        self.weights.set_ananicy(found.clone());
        self.ananicy = found;
    }

    /// The CPU sets of this machine for `pin_cores` (`Hardware::core_sets`), as found at start
    /// or on reload.
    pub fn set_cores(&mut self, cores: CoreSets) {
        self.tasks.set_cores(cores);
    }

    /// The settings `force_settings` names, by the name of the setting (`Tuner::force`).
    pub fn force(&mut self, settings: &BTreeSet<String>) {
        self.tuner.force(settings);
    }

    #[cfg(feature = "measure")]
    /// Hold `layer` over the profile of the running game `key` (`overrides.set`) for the
    /// connection `owner` of user `uid`, for at most `ttl`. The same connection may replace
    /// its override at any time; another one has to wait until it ends. `settings` is the JSON
    /// form of `layer`, for the status. Returns the game's name in messages and, per setting
    /// the layer names, the value it gets now (None: none, the setting goes back to the value
    /// it had before the games, as when no game wants it). The next scan writes them.
    #[allow(clippy::too_many_arguments)]
    pub fn set_override(
        &mut self,
        key: &str,
        layer: Layer,
        settings: serde_json::Value,
        owner: u64,
        uid: u32,
        ttl: Duration,
        now: Instant,
    ) -> Result<(String, BTreeMap<String, Option<String>>), OverrideRefused> {
        let game = self
            .active
            .get(key)
            .filter(|game| !game.profile.ignore)
            .ok_or(OverrideRefused::NotRunning)?;
        if self.gamemode.is_some() {
            return Err(OverrideRefused::Busy(
                "Feral GameMode is in use; GameCore changes no setting while it is".to_string(),
            ));
        }
        if let Some(other) = self.overrides.get(key).filter(|o| o.owner != owner) {
            return Err(OverrideRefused::Busy(format!(
                "uid {} holds an override for {} already, until its connection closes or it \
                 is cleared",
                other.status.uid, game.label
            )));
        }
        let touched = layer.settings();
        let profile = game.profile.with(&layer);
        let mut wishes = profile.wishes();
        // the settings of the game's threads and of its unit: what the daemon will give them,
        // so that whoever waits for the switch can compare (pin_cores as CPUs)
        let mut refused = BTreeMap::new();
        // what a scheduler decides itself, a scheduler ananicy-cpp would get in the way of
        for (name, skip) in self.held(&profile) {
            if touched.contains(&name) {
                refused.insert(name, format!("not set here: {}", skip.reason));
            }
        }
        let mut own = profile.thread_wishes();
        own.extend(
            profile
                .cpu_weight
                .wish()
                .map(|value| (CPU_WEIGHT.to_string(), value)),
        );
        own.retain(|name, _| touched.contains(name));
        refused.extend(self.tasks.not_written(&own));
        refused.extend(self.weights.not_written(&own));
        for (name, value) in own {
            match self.tasks.offers(&name, &value) {
                Ok(set) => {
                    wishes.insert(name, set);
                }
                Err(reason) => {
                    refused
                        .entry(name)
                        .or_insert(format!("not set here: {reason}"));
                }
            }
        }
        let theirs = |name: &String| {
            [
                tasks::NICE,
                tasks::IO_PRIORITY,
                tasks::PIN_CORES,
                CPU_WEIGHT,
            ]
            .contains(&name.as_str())
        };
        let named: BTreeMap<String, String> = wishes
            .iter()
            .filter(|(name, _)| touched.contains(*name) && !theirs(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        // also finds a value the setting would take another one for (a sched_ext mode the
        // scheduler does not have runs as auto): that is no value of its own to compare
        self.tuner.probe(&named);
        refused.extend(self.tuner.not_written(&named));
        let known: BTreeSet<&str> = self.tuner.names().collect();
        for name in touched
            .iter()
            .filter(|name| !known.contains(self.tuner.key(name)) && !theirs(name))
        {
            refused.insert(name.clone(), "not available here, not written".to_string());
        }
        if !refused.is_empty() {
            return Err(OverrideRefused::NotWritten(refused));
        }
        let wants = touched
            .iter()
            .map(|name| (name.clone(), wishes.get(name).cloned()))
            .collect();
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let label = game.label.clone();
        let since = self
            .overrides
            .get(key)
            .map_or(unix, |held| held.status.since);
        let describe = layer.words();
        log::info(format!(
            "temporary override for {label} by uid {uid}: {describe} (for {} s at most)",
            ttl.as_secs()
        ));
        self.overrides.insert(
            key.to_string(),
            Override {
                layer,
                status: OverrideStatus {
                    settings,
                    describe,
                    uid,
                    since,
                    until: unix + ttl.as_secs(),
                },
                owner,
                until: now + ttl,
            },
        );
        self.note_override(key);
        Ok((label, wants))
    }

    #[cfg(feature = "measure")]
    /// End overrides (`overrides.clear`): the one of game `key`, whoever set it, or with None
    /// those of connection `owner`. Returns the keys of the games whose override ended.
    pub fn clear_override(&mut self, key: Option<&str>, owner: u64) -> Vec<String> {
        let keys: Vec<String> = self
            .overrides
            .iter()
            .filter(|(game, held)| match key {
                Some(key) => *game == key,
                None => held.owner == owner,
            })
            .map(|(game, _)| game.clone())
            .collect();
        for game in &keys {
            self.end_override(game, "cleared");
        }
        keys
    }

    #[cfg(feature = "measure")]
    /// The connection `owner` closed: its overrides end. True when there was one.
    pub fn connection_closed(&mut self, owner: u64) -> bool {
        let keys: Vec<String> = self
            .overrides
            .iter()
            .filter(|(_, held)| held.owner == owner)
            .map(|(game, _)| game.clone())
            .collect();
        for game in &keys {
            self.end_override(game, "its connection closed");
        }
        !keys.is_empty()
    }

    #[cfg(feature = "measure")]
    fn end_override(&mut self, key: &str, reason: &str) {
        let Some(held) = self.overrides.remove(key) else {
            return;
        };
        let name = self
            .active
            .get(key)
            .map_or_else(|| key.to_string(), |game| game.label.clone());
        log::info(format!(
            "temporary override for {name} ended ({reason}): {}; its profile applies again",
            held.status.describe
        ));
        self.note_override(key);
    }

    #[cfg(feature = "measure")]
    /// Tell who follows that a game's override came, changed or went.
    fn note_override(&mut self, key: &str) {
        if let Some(game) = self.active.get(key) {
            let changed = game_status(
                game,
                &self.tuner,
                &self.tasks,
                &self.weights,
                self.overrides.get(key),
                &self.held(&game.profile),
            );
            self.note(|| Event::Changed(changed));
        }
    }

    /// Replace the configuration. A running game stays active and gets its new profile; the next
    /// scan brings the settings to what the profiles ask for now, so only the difference is
    /// written. No start or stop command runs for that.
    pub fn set_config(&mut self, config: Config) {
        // ananicy-cpp may have started or changed its rules since: look again at the next scan
        self.ananicy_looked = None;
        self.names = config.process_names();
        self.steam_ids = config.steam_ids();
        self.tuner.set_free(config.free_names());
        self.config = config;
        let resolved: Vec<(Resolved, Option<String>)> = self
            .active
            .iter()
            .map(|(key, game)| {
                let regex = self.regex_for(key, &game.pids, game.regex.as_deref());
                (self.config.resolve(key, regex), self.regex_name(regex))
            })
            .collect();
        let mut changed = Vec::new();
        // the scheduler of the games as it was; the next scan brings it to the new profiles
        let sched = Sched {
            gamecore: self.scx_running(),
            now: self.scx_now.clone(),
            refused: self.scx_refused(),
            x3d: self
                .tuner
                .changed()
                .get(knobs::X3D_MODE)
                .map(|changed| changed.set.clone()),
            ananicy: self.ananicy.as_ref(),
        };
        for ((key, game), (resolved, regex)) in self.active.iter_mut().zip(resolved) {
            let Resolved { profile, why } = resolved;
            let held = held_back(&profile, &sched);
            game.why = why;
            game.regex = regex;
            if profile != game.profile {
                game.label = label(&profile, game.uid);
                if !profile.ignore {
                    self.tuner.probe(&profile.wishes());
                    log::info(format!(
                        "new profile for running game {}: {}",
                        game.label,
                        describe(&profile, &self.tuner, &self.tasks, &self.weights, &held)
                    ));
                }
                game.profile = profile;
                if !game.profile.ignore {
                    changed.push(game_status(
                        game,
                        &self.tuner,
                        &self.tasks,
                        &self.weights,
                        self.overrides.get(key),
                        &held,
                    ));
                }
            }
        }
        for game in changed {
            self.note(|| Event::Changed(game));
        }
        self.review = true;
    }

    /// Keep the list of active games in `file`, and first take over the games a previous daemon
    /// left there: they are active again without their start command, under the profile the
    /// current configuration gives them. The first scan sorts out what is no game any more.
    ///
    /// A game that ended while no daemon was running is taken over like the others, is then
    /// missed by the scans, and gets its stop command once the grace period has passed, so that
    /// start and stop stay paired. One that was also started again meanwhile is two runs; the
    /// first scan deals with that (see `tick`). docs/service.md describes both under "Restarting or
    /// stopping the service while a game runs".
    pub fn resume(&mut self, file: PathBuf, now: Instant) {
        if let Ok(text) = fs::read_to_string(&file) {
            match serde_json::from_str::<Vec<SavedGame>>(&text) {
                Ok(saved) => {
                    for game in saved {
                        let regex = self.regex_for(&game.key, &game.pids, game.regex.as_deref());
                        let Resolved { profile, why } = self.config.resolve(&game.key, regex);
                        let label = label(&profile, game.uid);
                        log::info(format!(
                            "taking over from the previous run, no start command: {label}"
                        ));
                        let taken = ActiveGame {
                            profile,
                            why,
                            regex: self.regex_name(regex),
                            label,
                            pids: game.pids,
                            starts: game.starts,
                            uid: game.uid,
                            env: game.env,
                            since: game.since,
                            last_seen: now,
                            seq: self.next_seq,
                        };
                        self.next_seq += 1;
                        self.active.insert(game.key, taken);
                    }
                    self.review = true;
                    self.taken_over = true;
                    self.saved_games = text;
                }
                Err(error) => log::warn(format!(
                    "{}: not readable ({error}); games that are running now count as newly started",
                    file.display()
                )),
            }
        }
        self.games_file = Some(file);
    }

    /// The regex profile that applies to a running game under the current configuration: the
    /// one that wins for the first of its processes that still counts as this game. That is
    /// what a scan decides for a game it sees for the first time. With none of its processes
    /// left it is the one that applied before (`known`), if there still is one of that name.
    fn regex_for(&self, key: &str, pids: &[u32], known: Option<&str>) -> Option<usize> {
        let procs: Vec<_> = pids
            .iter()
            .filter_map(|pid| scanner::read_proc(&self.proc_root, *pid, self.config.min_uid))
            .collect();
        if procs.is_empty() {
            return self.config.regex.index_of(known?);
        }
        procs
            .into_iter()
            .filter_map(|proc| {
                scanner::classify(
                    &proc,
                    &self.names,
                    &self.steam_ids,
                    &self.config,
                    &self.steam_apps,
                )
            })
            .find(|hit| hit.key == key && !hit.ignored)
            .and_then(|hit| hit.regex)
    }

    fn regex_name(&self, index: Option<usize>) -> Option<String> {
        Some(self.config.regex.get(index?)?.name.clone())
    }

    /// One scan of /proc and everything that follows from it; then the processes of the
    /// running games are watched for their end.
    pub fn tick(&mut self, now: Instant) {
        self.scan(now);
        self.last_scan = Some(now);
        let pids: Vec<u32> = self
            .active
            .values()
            .flat_map(|game| game.pids.iter().copied())
            .collect();
        self.exits.watch(pids);
    }

    /// When the next scan is due, at the latest at `regular`: at once when the process of a
    /// game was gone before it could be watched, and when a game that is gone has been gone
    /// for the grace period, so that it ends then and not only with the scan after.
    pub fn next_scan(&mut self, now: Instant, regular: Instant) -> Instant {
        if self.exits.take_missed() {
            return now;
        }
        let Some(last_scan) = self.last_scan else {
            return regular;
        };
        self.active
            .values()
            .filter(|game| game.last_seen < last_scan)
            .filter_map(|game| game.last_seen.checked_add(self.config.grace))
            .fold(regular, Instant::min)
    }

    /// What to wait on besides the socket: a descriptor for each process of the running
    /// games, readable once it is gone. Then the next scan is due at once.
    pub fn exit_fds(&self) -> Vec<std::os::fd::RawFd> {
        self.exits.fds()
    }

    /// The scan itself (`tick`).
    fn scan(&mut self, now: Instant) {
        // The processes of the running games are read in full at every scan. A process whose
        // pidfd turned readable is one of them; it is no longer watched.
        self.exits.take_ended();
        let always: Vec<u32> = self
            .active
            .values()
            .flat_map(|game| game.pids.iter().copied())
            .collect();
        let procs = self.watch.scan(now, self.config.min_uid, &always);
        let gamemoded = scanner::gamemode_daemons(procs);
        let found = scanner::detect(
            procs,
            &self.names,
            &self.steam_ids,
            &self.config,
            &self.steam_apps,
        );
        if std::mem::take(&mut self.review) {
            self.drop_former_games(&found);
        }

        let taken_over = std::mem::take(&mut self.taken_over);
        for (key, detected) in &found {
            // Taken over, but none of the saved processes is left while the game is there with
            // others: it ended and was started again while no daemon was running. Those are two
            // runs, so the first gets its stop command (with what was saved of it) and the
            // second starts below like any new game. Without saved start times the processes
            // cannot be told apart, and the game counts as the same run.
            let previous_run_over = taken_over
                && self.active.get(key).is_some_and(|game| {
                    !game.starts.is_empty() && !still_running(&self.proc_root, game)
                });
            if previous_run_over {
                if let Some(previous) = self.active.remove(key) {
                    log::info(format!(
                        "game ended while no daemon was running: {}",
                        previous.label
                    ));
                    self.run_script("stop", &previous);
                    self.note(|| Event::Ended {
                        key: key.clone(),
                        name: previous.label.clone(),
                        by_configuration: false,
                    });
                }
            }
            if let Some(game) = self.active.get_mut(key) {
                if game.pids != detected.pids {
                    game.pids.clone_from(&detected.pids);
                    game.starts.retain(|pid, _| detected.pids.contains(pid));
                    for pid in &detected.pids {
                        if !game.starts.contains_key(pid) {
                            if let Some(start) = scanner::start_time(&self.proc_root, *pid) {
                                game.starts.insert(*pid, start);
                            }
                        }
                    }
                }
                game.last_seen = now;
                continue;
            }
            let Resolved { profile, why } = self.config.resolve(key, detected.regex);
            if profile.ignore {
                continue;
            }
            let title = title(&profile, detected.uid);
            let start = seen::Start {
                key: key.clone(),
                kind: if is_appid(key) {
                    seen::Kind::Steam
                } else {
                    seen::Kind::Program
                },
                name: seen_name(&profile, title.as_deref()),
                by: if is_appid(key) {
                    seen::By::Steam
                } else if self.config.games.contains_key(key) {
                    seen::By::Profile
                } else {
                    seen::By::Regex
                },
                regex: self.regex_name(detected.regex),
                uid: detected.uid,
                at: 0,
            };
            let game = ActiveGame {
                regex: self.regex_name(detected.regex),
                label: label_with(&profile, title.as_deref()),
                pids: detected.pids.clone(),
                starts: detected
                    .pids
                    .iter()
                    .filter_map(|pid| Some((*pid, scanner::start_time(&self.proc_root, *pid)?)))
                    .collect(),
                uid: detected.uid,
                env: script::session_env(&scanner::read_environ(&self.proc_root, detected.pids[0])),
                since: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
                last_seen: now,
                profile,
                why,
                seq: self.next_seq,
            };
            self.next_seq += 1;
            // what is said about it knows already which of its settings this machine lacks
            self.tuner.probe(&game.profile.wishes());
            // what another running game outdoes is said with the setting
            self.active.insert(key.clone(), game);
            let mut remarks = self.outdone(key);
            let Some(game) = self.active.remove(key) else {
                continue;
            };
            remarks.extend(self.tuner.not_written(&game.profile.wishes()));
            // set in the profile, not applied (`held_back`): said with the setting
            let held = self.held(&game.profile);
            for (name, skip) in &held {
                remarks.insert(name.clone(), format!("not applied: {}", skip.reason));
            }
            log::info(format!(
                "game started: {} (pid {}): {}; profile: {}",
                game.label,
                game.pids[0],
                game.profile.describe_here(&remarks),
                game.why.describe()
            ));
            self.run_script("start", &game);
            self.seen.started(seen::Start {
                at: game.since,
                ..start
            });
            let started = game_status(&game, &self.tuner, &self.tasks, &self.weights, None, &held);
            self.note(|| Event::Started(started));
            self.active.insert(key.clone(), game);
            // a new game: whether ananicy-cpp runs now is asked at once, not within the minute
            self.ananicy_looked = None;
        }

        let grace = self.config.grace;
        let ended: Vec<String> = self
            .active
            .iter()
            .filter(|(key, game)| {
                !found.contains_key(*key) && now.saturating_duration_since(game.last_seen) >= grace
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in ended {
            if let Some(game) = self.active.remove(&key) {
                log::info(format!("game ended: {}", game.label));
                self.run_script("stop", &game);
                self.note(|| Event::Ended {
                    key,
                    name: game.label.clone(),
                    by_configuration: false,
                });
            }
        }

        // an override ends with its game, and when its time has run out
        #[cfg(feature = "measure")]
        let over: Vec<(String, &'static str)> = self
            .overrides
            .iter()
            .filter_map(|(key, held)| {
                if !self.active.contains_key(key) {
                    Some((key.clone(), "the game ended"))
                } else if now >= held.until {
                    Some((key.clone(), "its time ran out"))
                } else {
                    None
                }
            })
            .collect();
        #[cfg(feature = "measure")]
        for (key, reason) in over {
            self.end_override(&key, reason);
        }

        // While GameMode is in use nothing is wanted: what GameCore had set goes back (a value
        // GameMode or anyone else has changed since is left as it is, see `Tuner::restore`)
        // and nothing is remembered. Once GameMode is out of use the profiles apply again, and
        // the values found then are the ones to return to.
        //
        // By the time GameCore notices GameMode, GameMode has taken the values it found -
        // GameCore's - for the original ones, and writes them back when its last game leaves.
        // So GameCore remembers what it had changed (`Tuner::step_aside`), and once GameMode
        // is out of use it takes a value GameMode wrote back for what it is (`Tuner::reclaim`).
        // GameMode may write a moment after it reports no game, hence the settling time.
        // the scheduler that runs now, whoever started it: what it decides itself is not
        // written, and the X3D mode is not switched under it
        self.scx_now = scx_in_kernel(&self.sys);
        // ananicy-cpp first: what it sets is left to it, and a scheduler it would get in the
        // way of is not started
        let asks_ananicy = self.active.values().any(|game| {
            !game.profile.ignore
                && (game.profile.scx_named().is_some()
                    || !game.profile.thread_wishes().is_empty()
                    || game.profile.cpu_weight.wish().is_some())
        });
        if asks_ananicy {
            self.look_for_ananicy(now);
        }
        let wanted = self.wanted();
        let threads = self.thread_wishes();
        let weights = self.game_weights();
        let wants_any = !wanted.is_empty()
            || threads.iter().any(|game| !game.wishes.is_empty())
            || weights.iter().any(|game| game.wish.is_some());
        if self.watch_gamemode(gamemoded, wants_any, now) {
            self.tuner.step_aside();
            self.tasks.restore_all();
            self.weights.step_aside();
        } else {
            if self.tuner.has_handed_over() {
                let settling = self
                    .gamemode_left
                    .is_some_and(|left| now.saturating_duration_since(left) <= GAMEMODE_SETTLES);
                if settling {
                    self.tuner.reclaim();
                } else {
                    self.tuner.forget_handed_over();
                }
            }
            self.tuner.apply(&wanted);
            self.tasks.apply(&threads);
            self.weights.apply(&weights);
            self.say_waiting();
            self.say_held();
        }
        self.collect_commands();
        self.save_games();
        self.write_status();
    }

    /// Is Feral GameMode in use? It is when a game is registered with a `gamemoded` of this
    /// scan (`daemons`). Coming into use and going out of use is said once each, not on every
    /// scan; `status` shows it for as long as it lasts.
    ///
    /// A `gamemoded` process alone does not tell: GameMode starts its daemon on the first
    /// request and the daemon then stays, with or without a game. So it is asked - but only
    /// while the answer matters: GameCore has a setting to change (`wants_settings`), or
    /// GameMode was in use at the last scan and may have gone out of use. With no `gamemoded`
    /// there is nobody to ask, and asking would start one. A daemon that cannot be asked
    /// counts as in use.
    fn watch_gamemode(
        &mut self,
        daemons: Vec<(u32, u32)>,
        wants_settings: bool,
        now: Instant,
    ) -> bool {
        let clients = if daemons.is_empty() {
            Some(0)
        } else if wants_settings || self.gamemode.is_some() {
            let uids: BTreeSet<u32> = daemons.iter().map(|(uid, _)| *uid).collect();
            uids.into_iter()
                .map(|uid| (self.gamemode_probe)(uid))
                .sum::<Option<u32>>()
        } else {
            return false;
        };
        match self.note_gamemode(daemons, clients) {
            Some(GameModeChange::Started) => self.warn_about_gamemode(),
            Some(GameModeChange::Ended) => {
                self.gamemode_left = Some(now);
                log::info(if self.active.is_empty() {
                    "GameMode is no longer in use: GameCore changes settings again"
                } else {
                    "GameMode is no longer in use: GameCore applies the profiles of the running \
                     games again"
                });
            }
            None => {}
        }
        self.gamemode.is_some()
    }

    /// Remember whether GameMode is in use, and report when that changed with this scan.
    /// `clients` are the games registered with the `daemons`, None when they could not be asked.
    fn note_gamemode(
        &mut self,
        daemons: Vec<(u32, u32)>,
        clients: Option<u32>,
    ) -> Option<GameModeChange> {
        if clients == Some(0) {
            return self.gamemode.take().map(|_| GameModeChange::Ended);
        }
        if let Some(seen) = &mut self.gamemode {
            // one game more or less, another gamemoded: still in use, nothing new to say
            seen.daemons = daemons;
            seen.clients = clients;
            return None;
        }
        self.gamemode = Some(GameModeSeen {
            daemons,
            clients,
            since: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        });
        Some(GameModeChange::Started)
    }

    /// The one warning for GameMode coming into use, followed by what the user can do.
    fn warn_about_gamemode(&self) {
        let Some(seen) = &self.gamemode else {
            return;
        };
        let (users, pids) = (seen.users().join(", "), join_pids(&seen.pids()));
        let what = match seen.clients {
            Some(1) => format!(
                "GameMode is in use: 1 game is registered with gamemoded of {users} (pid {pids})."
            ),
            Some(count) => format!(
                "GameMode is in use: {count} games are registered with gamemoded of {users} \
                 (pid {pids})."
            ),
            None => format!(
                "GameMode may be in use: gamemoded is running for {users} (pid {pids}) and \
                 GameCore cannot ask it whether a game is registered, so it assumes one is."
            ),
        };
        log::warn(format!(
            "{what} {GAMEMODE_MESSAGE}{} What you can do:",
            if self.tuner.changed().is_empty() {
                ""
            } else {
                " What GameCore has set goes back now."
            }
        ));
        for step in GAMEMODE_ADVICE {
            log::info(format!("  - {step}"));
        }
    }

    /// Restore every setting and remove the status file. The games keep running, so no stop
    /// command runs; the list of active games stays behind for the daemon that starts next.
    pub fn shutdown(&mut self) {
        self.tuner.restore_all();
        self.tasks.restore_all();
        self.weights.restore_all();
        // A command handed to systemd a moment ago must have arrived there before we are gone
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.children.iter().any(|running| running.handed_over) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            self.collect_commands();
        }
        if let Some(path) = &self.status_file {
            let _ = fs::remove_file(path);
        }
    }

    /// Forget commands that have finished, and say so when systemd refused one.
    fn collect_commands(&mut self) {
        self.children
            .retain_mut(|running| match running.child.try_wait() {
                Ok(Some(status)) => {
                    if running.handed_over && !status.success() {
                        log::warn(format!(
                            "systemd-run could not start the {} ({status})",
                            running.what
                        ));
                    }
                    false
                }
                _ => true,
            });
    }

    /// Write the active games to `games.json` when they changed; no games, no file.
    fn save_games(&mut self) {
        let Some(path) = self.games_file.clone() else {
            return;
        };
        let text = if self.active.is_empty() {
            String::new()
        } else {
            let mut oldest_first: Vec<(&String, &ActiveGame)> = self.active.iter().collect();
            oldest_first.sort_by_key(|(_, game)| game.seq);
            let games: Vec<SavedGame> = oldest_first
                .into_iter()
                .map(|(key, game)| SavedGame {
                    key: key.clone(),
                    uid: game.uid,
                    pids: game.pids.clone(),
                    starts: game.starts.clone(),
                    regex: game.regex.clone(),
                    since: game.since,
                    env: game.env.clone(),
                })
                .collect();
            serde_json::to_string(&games).unwrap_or_default()
        };
        if text == self.saved_games {
            return;
        }
        let written = if text.is_empty() {
            match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            write_private(&path, &text)
        };
        match written {
            Ok(()) => self.saved_games = text,
            Err(error) => {
                log::warn(format!(
                    "cannot write {}: {error}; after a restart running games count as newly started",
                    path.display()
                ));
                self.games_file = None;
            }
        }
    }

    #[cfg(test)]
    pub fn active_keys(&self) -> Vec<&str> {
        self.active.keys().map(String::as_str).collect()
    }

    /// After a configuration change: forget active games the new configuration no longer counts
    /// as games (ignored, taken off the list, Steam detection switched off). A game that is
    /// merely gone from this scan is not meant; it ends the usual way, after the grace period.
    ///
    /// Such a program is dropped without its stop command, because it keeps running; the
    /// settings follow with this scan.
    fn drop_former_games(&mut self, found: &BTreeMap<String, scanner::Detected>) {
        let proc_root = &self.proc_root;
        let mut dropped = Vec::new();
        self.active.retain(|key, game| {
            let running = still_running(proc_root, game);
            let still_a_game = !game.profile.ignore && (found.contains_key(key) || !running);
            if !still_a_game {
                log::info(format!(
                    "no game any more under the new configuration, left alone from now on: {}",
                    game.label
                ));
                dropped.push((key.clone(), game.label.clone()));
            }
            still_a_game
        });
        for (key, name) in dropped {
            self.note(|| Event::Ended {
                key,
                name,
                by_configuration: true,
            });
        }
    }

    /// The wishes of the running games for the sched_ext scheduler, the game that started
    /// first first (`ActiveGame::seq`). That one has its way; switching the scheduler
    /// would hold every running game up for a moment, so a later game's other wish waits.
    fn scx_wishes(&self) -> Vec<(&ActiveGame, String)> {
        let mut wishes: Vec<(&ActiveGame, String)> = self
            .active
            .values()
            .filter(|game| scx_blocked(&game.profile, self.ananicy.as_ref()).is_none())
            .filter_map(|game| Some((game, game.profile.scx_wish()?)))
            .collect();
        wishes.sort_by_key(|(game, _)| game.seq);
        wishes
    }

    /// The sched_ext scheduler GameCore runs for the games: that of the wish that has its way.
    fn scx_running(&self) -> Option<String> {
        if self.scx_refused() {
            return None;
        }
        let wishes = self.scx_wishes();
        let (game, _) = wishes.first()?;
        game.profile.scx_named().map(str::to_string)
    }

    /// The scheduler the games want is not started (skipped): scx.service runs, a scheduler
    /// runs that scx_loader did not start, or it is not installed.
    fn scx_refused(&self) -> bool {
        self.tuner.skipped().contains_key(knobs::SCHED_EXT)
    }

    /// What GameCore holds back of `profile` now (`held_back`).
    fn held(&self, profile: &Profile) -> BTreeMap<String, knobs::Skipped> {
        held_back(profile, &self.sched())
    }

    /// What is known of the sched_ext scheduler now (`Sched`).
    fn sched(&self) -> Sched<'_> {
        Sched {
            gamecore: self.scx_running(),
            now: self.scx_now.clone(),
            refused: self.scx_refused(),
            x3d: self
                .tuner
                .changed()
                .get(knobs::X3D_MODE)
                .map(|changed| changed.set.clone()),
            ananicy: self.ananicy.as_ref(),
        }
    }

    /// `profile` as GameCore writes it now: without what it holds back.
    fn applied(&self, profile: &Profile) -> Profile {
        profile.without(self.held(profile).keys())
    }

    /// Say once in the log what is held back of a game's settings, and why.
    fn say_held(&mut self) {
        let now: BTreeMap<String, BTreeMap<String, knobs::Skipped>> = self
            .active
            .iter()
            .filter(|(_, game)| !game.profile.ignore)
            .map(|(key, game)| (key.clone(), self.held(&game.profile)))
            .collect();
        for (key, held) in &now {
            let Some(game) = self.active.get(key) else {
                continue;
            };
            for (name, skip) in held {
                if self.held_said.get(key).and_then(|said| said.get(name)) != Some(skip) {
                    log::info(format!(
                        "{name}: '{}' for {} is not set: {}",
                        skip.value, game.label, skip.reason
                    ));
                }
            }
        }
        self.held_said = now;
    }

    /// The games whose sched_ext wish waits for the game that has its way.
    fn scx_waiting(&self) -> Vec<Waiting> {
        let wishes = self.scx_wishes();
        let Some((_, first)) = wishes.first() else {
            return Vec::new();
        };
        wishes
            .iter()
            .filter(|(_, wish)| wish != first)
            .map(|(game, wish)| Waiting {
                key: game.profile.key.clone(),
                name: game.label.clone(),
                value: wish.clone(),
            })
            .collect()
    }

    /// Say once in the log that a game's wish waits, and for which game.
    fn say_waiting(&mut self) {
        let waiting = self.scx_waiting();
        let now: BTreeSet<(String, String)> = waiting
            .iter()
            .map(|wish| (wish.key.clone(), wish.value.clone()))
            .collect();
        if let Some((first, set)) = self.scx_wishes().first() {
            for wish in &waiting {
                if !self
                    .waiting_said
                    .contains(&(wish.key.clone(), wish.value.clone()))
                {
                    log::info(format!(
                        "{}: '{}' for {} waits until {} ends, which started first and runs with '{set}'",
                        knobs::SCHED_EXT,
                        wish.value,
                        wish.name,
                        first.label
                    ));
                }
            }
        }
        self.waiting_said = now;
    }

    /// What each running game asks the settings of its own threads for, the game that started
    /// first first: a thread both find belongs to that one.
    fn thread_wishes(&self) -> Vec<GameWish> {
        let mut by_age: Vec<(&String, &ActiveGame)> = self
            .active
            .iter()
            .filter(|(_, game)| !game.profile.ignore)
            .collect();
        by_age.sort_by_key(|(_, game)| game.seq);
        by_age
            .into_iter()
            .map(|(key, game)| GameWish {
                key: key.clone(),
                label: game.label.clone(),
                pids: game.pids.clone(),
                // an override has the last word on what it names
                wishes: self.applied(&self.with_override(key, game)).thread_wishes(),
            })
            .collect()
    }

    /// What each running game asks the CPU weight of its unit for, the game that started first
    /// first: of several games in one unit, that one has its way.
    fn game_weights(&self) -> Vec<GameWeight> {
        let mut by_age: Vec<(&String, &ActiveGame)> = self
            .active
            .iter()
            .filter(|(_, game)| !game.profile.ignore)
            .collect();
        by_age.sort_by_key(|(_, game)| game.seq);
        by_age
            .into_iter()
            .map(|(key, game)| GameWeight {
                key: key.clone(),
                label: game.label.clone(),
                pids: game.pids.clone(),
                wish: self
                    .applied(&self.with_override(key, game))
                    .cpu_weight
                    .wish(),
            })
            .collect()
    }

    /// The profile of game `key` with its override, if one holds, laid on top.
    fn with_override(&self, key: &str, game: &ActiveGame) -> Profile {
        match self.overrides.get(key) {
            Some(held) => game.profile.with(&held.layer),
            None => game.profile.clone(),
        }
    }

    /// What the running games ask for together: the cache wins over the clock, a switch (the
    /// split-lock mitigation, the idle inhibitor) is on as soon as one game wants it, and of the power profiles the strongest wins
    /// ([`PowerProfile::strongest`]). A free setting and the sched_ext scheduler have no order
    /// of their values: the game that started first has them, until it ends and the next
    /// oldest one does ([`Daemon::scx_wishes`]).
    fn wanted(&self) -> BTreeMap<String, String> {
        let mut wanted = BTreeMap::new();
        // what a sched_ext scheduler decides itself is not written (`held_back`)
        let applied: Vec<Profile> = self
            .active
            .values()
            .map(|game| self.applied(&game.profile))
            .collect();
        let profiles = || applied.iter();
        let x3d = if profiles().any(|p| p.x3d_mode == X3dMode::Cache) {
            X3dMode::Cache
        } else if profiles().any(|p| p.x3d_mode == X3dMode::Frequency) {
            X3dMode::Frequency
        } else {
            X3dMode::Keep
        };
        if let Some(mode) = x3d.sysfs() {
            wanted.insert(knobs::X3D_MODE.to_string(), mode.to_string());
        }
        if profiles().any(|p| p.disable_split_lock) {
            wanted.insert(knobs::SPLIT_LOCK.to_string(), "0".to_string());
        }
        if let Some(profile) = PowerProfile::strongest(profiles().map(|p| p.power_profile)).name() {
            wanted.insert(knobs::POWER_PROFILE.to_string(), profile.to_string());
        }
        if let Some((_, wish)) = self.scx_wishes().into_iter().next() {
            wanted.insert(knobs::SCHED_EXT.to_string(), wish);
        }
        if profiles().any(|p| p.inhibit_idle) {
            wanted.insert(
                knobs::IDLE_INHIBITOR.to_string(),
                crate::idle::ON.to_string(),
            );
        }
        let mut by_age: Vec<&ActiveGame> = self.active.values().collect();
        by_age.sort_by_key(|game| game.seq);
        for game in by_age.into_iter().filter(|game| !game.profile.ignore) {
            // names that lead to one file are one setting: the oldest game has its way
            for (name, value) in &self.applied(&game.profile).free {
                wanted
                    .entry(self.tuner.key(name).to_string())
                    .or_insert_with(|| value.clone());
            }
        }
        // An override has the last word on the settings it names, over every game: what the
        // game's profile gets with it on top, or nothing, so that the setting goes back.
        for (key, held) in &self.overrides {
            let Some(game) = self.active.get(key).filter(|game| !game.profile.ignore) else {
                continue;
            };
            let wishes = self
                .tuner
                .keyed(self.applied(&game.profile.with(&held.layer)).wishes());
            for name in held.layer.settings() {
                let name = self.tuner.key(&name).to_string();
                match wishes.get(&name) {
                    Some(value) => wanted.insert(name, value.clone()),
                    None => wanted.remove(&name),
                };
            }
        }
        // While a scheduler runs the X3D mode stays as it is: as GameCore set it before the
        // scheduler started, or untouched. So at the end the scheduler goes back first, and the
        // mode with the next scan.
        if self.scx_now.is_some() {
            match self.tuner.changed().get(knobs::X3D_MODE) {
                Some(changed) => wanted.insert(knobs::X3D_MODE.to_string(), changed.set.clone()),
                None => wanted.remove(knobs::X3D_MODE),
            };
        }
        wanted
    }

    /// The wishes of game `key` that another running game outdoes, with the value that has
    /// its way and the game it is from: "performance of wow.exe wins". A wish for sched_ext
    /// waits for its turn and is said so of its own (`say_waiting`).
    fn outdone(&self, key: &str) -> BTreeMap<String, String> {
        let Some(game) = self.active.get(key) else {
            return BTreeMap::new();
        };
        let wanted = self.wanted();
        let mut others: Vec<&ActiveGame> = self
            .active
            .iter()
            .filter(|(other, _)| *other != key)
            .map(|(_, game)| game)
            .collect();
        others.sort_by_key(|game| game.seq);
        let wishes = |game: &ActiveGame| self.tuner.keyed(self.applied(&game.profile).wishes());
        self.applied(&game.profile)
            .wishes()
            .into_iter()
            .filter(|(name, _)| name != knobs::SCHED_EXT)
            .filter_map(|(name, value)| {
                let key = self.tuner.key(&name);
                let winner = wanted.get(key).filter(|winner| **winner != value)?;
                let other = others
                    .iter()
                    .find(|other| wishes(other).get(key) == Some(winner))?;
                let remark = format!("{winner} of {} wins", other.label);
                Some((name, remark))
            })
            .collect()
    }

    /// The name of the file the free setting `name` leads to, where another name of the
    /// configuration leads to it as well; else `name` (see [`Tuner::set_free`]).
    pub fn free_file(&self, name: &str) -> String {
        self.tuner.key(name).to_string()
    }

    /// The free settings of the configuration that cannot be used on this machine, with why
    /// (see [`Knob::unavailable`]): asked of the service itself, so that what only shows
    /// there - its namespaces, its capabilities - is said before a game wants the setting.
    pub fn free_unavailable(&mut self) -> BTreeMap<String, String> {
        self.tuner.free_unavailable()
    }

    /// Name and current value of each free setting the daemon looks after; None where the
    /// machine lacks it.
    pub fn read_free(&mut self) -> Vec<(String, Option<String>)> {
        self.tuner.read_free()
    }

    fn run_script(&mut self, event: &str, game: &ActiveGame) {
        let command = if event == "start" {
            &game.profile.start
        } else {
            &game.profile.stop
        };
        if command.is_empty() {
            return;
        }
        if self.dry_run {
            log::info(format!(
                "[dry run] {event} command for {}: {command}",
                game.label
            ));
            return;
        }
        let vars = [
            ("GAMECORE_EVENT", event.to_string()),
            ("GAMECORE_GAME", game.profile.key.clone()),
            ("GAMECORE_NAME", game.label.clone()),
            (
                "GAMECORE_PID",
                game.pids.first().map(u32::to_string).unwrap_or_default(),
            ),
        ];
        let what = format!("{event} command for {}", game.label);
        let description = format!("GameCore {event} command: {}", game.label);
        match script::spawn(command, game.uid, &game.env, &vars, &description) {
            Ok(started) => self.children.push(Running {
                child: started.child,
                what,
                handed_over: started.handed_over,
            }),
            Err(error) => log::warn(format!("{what} failed to start: {error}")),
        }
    }

    /// Write the status file when what it says changed. It holds what only the daemon knows;
    /// producing it reads no setting, so comparing on every scan costs nothing.
    fn write_status(&mut self) {
        let Some(path) = self.status_file.clone() else {
            return;
        };
        let text = serde_json::to_string_pretty(&self.status()).unwrap_or_default();
        if self.written_status.as_ref() == Some(&text) {
            return;
        }
        let tmp = path.with_extension("tmp");
        match fs::write(&tmp, &text).and_then(|()| fs::rename(&tmp, &path)) {
            Ok(()) => self.written_status = Some(text),
            Err(error) => {
                log::warn(format!(
                    "cannot write {}: {error}; status reporting is off",
                    path.display()
                ));
                self.status_file = None;
            }
        }
    }

    /// The games being looked after and what was done to each setting. The current values are
    /// not part of it: whoever shows the status reads them at that moment (`read_status`).
    pub fn status(&self) -> Status {
        let games = self
            .active
            .iter()
            .map(|(key, game)| {
                game_status(
                    game,
                    &self.tuner,
                    &self.tasks,
                    &self.weights,
                    self.overrides.get(key),
                    &self.held(&game.profile),
                )
            })
            .collect();
        let changed = self.tuner.changed();
        let skipped = self.tuner.skipped();
        // while GameMode is in use nothing is set, so nothing waits either
        let waiting = if self.gamemode.is_none() {
            self.scx_waiting()
        } else {
            Vec::new()
        };
        let settings = self
            .tuner
            .names()
            .map(|name| {
                let entry = changed.get(name);
                let setting = SettingStatus {
                    current: None,
                    set: entry.map(|entry| entry.set.clone()),
                    restore: entry.map(|entry| entry.saved.clone()),
                    skipped: skipped.get(name).cloned(),
                    waiting: if name == knobs::SCHED_EXT {
                        waiting.clone()
                    } else {
                        Vec::new()
                    },
                };
                (name.to_string(), setting)
            })
            .collect();
        let gamemode = self.gamemode.as_ref().map(|seen| GameModeStatus {
            users: seen.users(),
            pids: seen.pids(),
            clients: seen.clients,
            since: seen.since,
            message: GAMEMODE_MESSAGE.to_string(),
            advice: GAMEMODE_ADVICE
                .iter()
                .map(|step| step.to_string())
                .collect(),
        });
        Status {
            games,
            settings,
            gamemode,
            forced: self.config.force_settings.clone(),
        }
    }
}

/// A profile in words, a setting that is not written on this machine marked with why.
/// Why a sched_ext scheduler the profile names is not started: ananicy-cpp runs, and its rules
/// set what the scheduler reads (`schedlock::blocked_by`). None: nothing keeps it.
fn scx_blocked(profile: &Profile, ananicy: Option<&crate::ananicy::Ananicy>) -> Option<String> {
    let scheduler = profile.scx_named()?;
    let ananicy = ananicy?;
    crate::schedlock::blocked_by(scheduler, &ananicy.program, &ananicy.sets)
}

/// What GameCore knows of the sched_ext scheduler at a scan, for what it holds back.
struct Sched<'a> {
    /// The scheduler GameCore runs for the games: that of the wish that has its way.
    gamecore: Option<String>,
    /// The scheduler the kernel runs now (`/sys/kernel/sched_ext`), whoever started it.
    now: Option<String>,
    /// The scheduler the games want is not started (`Daemon::scx_refused`): while another
    /// runs, that one decides, not the one a profile names.
    refused: bool,
    /// The X3D mode GameCore holds, where it changed it.
    x3d: Option<String>,
    ananicy: Option<&'a crate::ananicy::Ananicy>,
}

/// What GameCore holds back of a game's profile, by setting: the value the profile asks for,
/// and why it is not written.
///
/// * What a sched_ext scheduler decides itself (`schedlock`): that of the scheduler the profile
///   names, else that of the scheduler GameCore runs for another game - there is one for all -,
///   else that of a scheduler that runs without GameCore. Where the scheduler the games want
///   is not started (skipped) and another runs, that of the one that runs.
/// * Another X3D mode than the one GameCore holds, while a scheduler runs: the mode is set
///   before a scheduler starts and kept while it runs.
/// * The scheduler the profile names, while ananicy-cpp's rules set what it reads.
fn held_back(profile: &Profile, sched: &Sched) -> BTreeMap<String, knobs::Skipped> {
    let mut held = BTreeMap::new();
    if profile.ignore {
        return held;
    }
    let mut values = profile.wishes();
    values.extend(profile.thread_wishes());
    values.extend(
        profile
            .cpu_weight
            .wish()
            .map(|w| (CPU_WEIGHT.to_string(), w)),
    );
    // a scheduler the profile names that is not started decides nothing while another runs
    let named = profile
        .scx_named()
        .filter(|_| !(sched.refused && sched.now.is_some()));
    let locks = match (named.or(sched.gamecore.as_deref()), &sched.now) {
        (Some(scheduler), _) => profile.locked_by(scheduler),
        (None, Some(running)) => profile.locked_by_running(running),
        (None, None) => BTreeMap::new(),
    };
    for (name, reason) in locks {
        let value = values.get(&name).cloned().unwrap_or_default();
        held.insert(name, knobs::Skipped { value, reason });
    }
    if let (Some(mode), Some(running)) = (profile.x3d_mode.sysfs(), &sched.now) {
        if sched.x3d.as_deref() != Some(mode) {
            let ours = sched.gamecore.as_deref() == Some(running.as_str());
            held.insert(
                knobs::X3D_MODE.to_string(),
                knobs::Skipped {
                    value: mode.to_string(),
                    reason: crate::schedlock::x3d_reason(running, ours),
                },
            );
        }
    }
    if let Some(reason) = scx_blocked(profile, sched.ananicy) {
        let value = profile.scx_wish().unwrap_or_default();
        held.insert(
            knobs::SCHED_EXT.to_string(),
            knobs::Skipped { value, reason },
        );
    }
    held
}

/// The sched_ext scheduler the kernel runs now, below `sys` (`/sys`): None while none is
/// loaded or the kernel has no sched_ext.
fn scx_in_kernel(sys: &Path) -> Option<String> {
    knobs::scx_attached(&sys.join("kernel/sched_ext"))
}

fn describe(
    profile: &Profile,
    tuner: &Tuner,
    tasks: &Tasks,
    weights: &Weights,
    held: &BTreeMap<String, knobs::Skipped>,
) -> String {
    let mut not_written = tuner.not_written(&profile.wishes());
    not_written.extend(tasks.not_written(&profile.thread_wishes()));
    let weight = profile
        .cpu_weight
        .wish()
        .map(|value| (CPU_WEIGHT.to_string(), value));
    not_written.extend(weights.not_written(&weight.into_iter().collect()));
    // what this game's processes do not get here (ananicy-cpp has it, its cores are missing)
    let mut own = tasks.status(&profile.key);
    own.extend(
        weights
            .status(&profile.key)
            .map(|weight| (CPU_WEIGHT.to_string(), weight)),
    );
    for (name, setting) in own {
        if let Some(skipped) = setting.skipped {
            not_written
                .entry(name)
                .or_insert(format!("not set here: {}", skipped.reason));
        }
    }
    // set in the profile, not applied: what a scheduler decides itself, a scheduler that
    // ananicy-cpp would get in the way of
    for (name, skip) in held {
        not_written.insert(name.clone(), format!("not applied: {}", skip.reason));
    }
    profile.describe_here(&not_written)
}

/// A game as the status shows it.
fn game_status(
    game: &ActiveGame,
    tuner: &Tuner,
    tasks: &Tasks,
    weights: &Weights,
    temporary: Option<&Override>,
    held: &BTreeMap<String, knobs::Skipped>,
) -> GameStatus {
    let mut settings = tasks.status(&game.profile.key);
    if let Some(weight) = weights.status(&game.profile.key) {
        settings.insert(CPU_WEIGHT.to_string(), weight);
    }
    // a setting held back is in the status with why, also one that is no thread's or unit's
    for (name, skip) in held {
        settings.insert(
            name.clone(),
            GameSetting {
                skipped: Some(skip.clone()),
                ..GameSetting::default()
            },
        );
    }
    GameStatus {
        key: game.profile.key.clone(),
        name: game.label.clone(),
        pids: game.pids.clone(),
        since: game.since,
        profile: describe(&game.profile, tuner, tasks, weights, held),
        why: game.why.clone(),
        settings,
        temporary: temporary.map(|held| held.status.clone()),
    }
}

fn join_pids(pids: &[u32]) -> String {
    pids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What `gamecore status` shows: the daemon's status file, completed with the values the
/// settings have at this moment (`current`, as `knobs::read_all` returns them).
pub fn read_status(path: &Path, current: Vec<(String, Option<String>)>) -> Result<Status, String> {
    let text = fs::read_to_string(path).map_err(|_| {
        format!(
            "no status at {} - is the gamecore service running?",
            path.display()
        )
    })?;
    let mut status: Status =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    for (name, value) in current {
        status.settings.entry(name).or_default().current = value;
    }
    Ok(status)
}

/// Is one of the game's processes still the same process? The pid must exist and have started
/// when the game's process did; where no start time was recorded, the pid alone has to do.
fn still_running(proc_root: &Path, game: &ActiveGame) -> bool {
    game.pids.iter().any(|pid| {
        proc_root.join(pid.to_string()).exists()
            && game
                .starts
                .get(pid)
                .is_none_or(|start| scanner::start_time(proc_root, *pid) == Some(*start))
    })
}

/// Replace `path` by a file only its owner can read: the session variables in it are nobody
/// else's business.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    // A leftover would keep its old mode
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(text.as_bytes())?;
    fs::rename(&tmp, path)
}

/// How a game is called in messages: its configured name, or for an unlisted Steam game the
/// title from the app manifest, each followed by the key to put into the configuration.
fn label(profile: &Profile, uid: u32) -> String {
    label_with(profile, title(profile, uid).as_deref())
}

/// `label` with the title already looked up.
fn label_with(profile: &Profile, title: Option<&str>) -> String {
    let key = &profile.key;
    match (is_appid(key), title) {
        (false, None) => key.clone(),
        (false, Some(title)) => format!("{title} ({key})"),
        (true, Some(title)) => format!("{title} (Steam {key})"),
        (true, None) => format!("Steam app {key}"),
    }
}

/// A game's name beside its key: the configured name, for an unlisted Steam game the title from
/// the app manifest. None: there is nothing but the key.
fn title(profile: &Profile, uid: u32) -> Option<String> {
    let key = &profile.key;
    if !is_appid(key) {
        return (!profile.name.eq_ignore_ascii_case(key)).then(|| profile.name.clone());
    }
    if profile.name != *key {
        Some(profile.name.clone())
    } else {
        user::lookup(uid).and_then(|user| scanner::steam_app_name(&user.home, key))
    }
}

/// The name the list of games seen keeps: the title, else the key (a Steam game "Steam app …").
fn seen_name(profile: &Profile, title: Option<&str>) -> String {
    match (title, is_appid(&profile.key)) {
        (Some(title), _) => title.to_string(),
        (None, true) => format!("Steam app {}", profile.key),
        (None, false) => profile.key.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knobs::{FileKnob, Knob};
    #[cfg(feature = "measure")]
    use crate::profile::{ScxMode, ScxScheduler};
    use crate::testutil::{end_proc, fake_proc, TempDir};
    use std::io;

    const CONFIG: &str = r#"
        grace = 5
        min_uid = 0
        [default]
        x3d_mode = "cache"
        [games.427520]
        name = "Factorio"
        x3d_mode = "frequency"
        disable_split_lock = false
        performance = false
        [games.228980]
        ignore = true
        [games."Wow.exe"]
        name = "World of Warcraft"
    "#;

    struct Fixture {
        dir: TempDir,
        daemon: Daemon,
        start: Instant,
    }

    /// Like power-profiles-daemon: set once, then left to whoever changes it by hand.
    struct SetOnce(FileKnob);

    impl Knob for SetOnce {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
    }

    /// The knobs of the fake system below `dir`.
    fn fake_knobs(dir: &Path, enforce_power: bool) -> Vec<(String, Box<dyn Knob>)> {
        let sys = dir.join("sys");
        let power = FileKnob::file(sys.join("power"));
        vec![
            (
                knobs::X3D_MODE.to_string(),
                Box::new(FileKnob::file(sys.join("x3d"))),
            ),
            (
                knobs::SPLIT_LOCK.to_string(),
                Box::new(FileKnob::file(sys.join("split"))),
            ),
            (
                knobs::POWER_PROFILE.to_string(),
                if enforce_power {
                    Box::new(power)
                } else {
                    Box::new(SetOnce(power))
                },
            ),
        ]
    }

    /// A daemon over the fake system in `dir`, started the way `gamecore run` starts it.
    fn start_daemon(dir: &Path, config: &str, now: Instant) -> Daemon {
        daemon_with(fake_knobs(dir, true), dir, config, now)
    }

    fn daemon_with(
        knobs: Vec<(String, Box<dyn Knob>)>,
        dir: &Path,
        config: &str,
        now: Instant,
    ) -> Daemon {
        // free settings below `free/sys` and `free/proc/sys`
        let free = dir.join("free");
        let tuner = Tuner::new(knobs, Some(dir.join("restore.json")), false);
        // units through the stand-in for systemctl in `dir`, where a test puts one
        let systemctl = dir.join("systemctl");
        let cgroup = dir.join("cgroup");
        let mut tuner = tuner.with_free_knobs(Box::new(move |name| {
            if crate::free::Kind::of(name) == Some(crate::free::Kind::Unit) {
                let command = ["/bin/sh", systemctl.to_str()?];
                let knob = crate::units::UnitKnob::with_command(name, &command, cgroup.clone())?
                    .with_own_cgroup("/system.slice/gamecore.service");
                return Some(Box::new(knob) as Box<dyn Knob>);
            }
            let knob = crate::free::knob_under(name, &crate::hardware::Roots::under(&free))?;
            Some(Box::new(knob) as Box<dyn Knob>)
        }));
        tuner.recover();
        let mut daemon = Daemon::new(
            Config::parse(config).unwrap(),
            tuner,
            dir.join("proc"),
            Some(dir.join("status.json")),
            false,
        );
        daemon.resume(dir.join("games.json"), now);
        // GameMode's answer on the fake system: the number in `gamemode-clients`, no answer
        // without that file. Every question leaves a line in `gamemode-asked`.
        let (clients, asked) = (dir.join("gamemode-clients"), dir.join("gamemode-asked"));
        daemon.set_gamemode_probe(Box::new(move |uid| {
            let mut log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&asked)
                .unwrap();
            writeln!(log, "{uid}").unwrap();
            fs::read_to_string(&clients).ok()?.trim().parse().ok()
        }));
        daemon
    }

    impl Fixture {
        fn new(config: &str) -> Fixture {
            let dir = TempDir::new("daemon");
            let sys = dir.path().join("sys");
            fs::create_dir_all(dir.path().join("proc")).unwrap();
            fs::create_dir_all(&sys).unwrap();
            fs::write(sys.join("x3d"), "frequency\n").unwrap();
            fs::write(sys.join("split"), "1\n").unwrap();
            fs::write(sys.join("power"), "balanced\n").unwrap();
            let start = Instant::now();
            let daemon = start_daemon(dir.path(), config, start);
            Fixture { dir, daemon, start }
        }

        /// What `systemctl restart gamecore` does: the daemon exits cleanly, a new one starts.
        fn restart_at(&mut self, seconds: u64, config: &str) {
            self.daemon.shutdown();
            self.daemon = start_daemon(
                self.dir.path(),
                config,
                self.start + Duration::from_secs(seconds),
            );
        }

        fn proc(&self) -> PathBuf {
            self.dir.path().join("proc")
        }

        fn tick_at(&mut self, seconds: u64) {
            self.daemon.tick(self.start + Duration::from_secs(seconds));
        }

        /// x3d mode, split-lock mitigation, power profile as the fake system has them now.
        fn settings(&self) -> (String, String, String) {
            let read = |name: &str| {
                fs::read_to_string(self.dir.path().join("sys").join(name))
                    .unwrap()
                    .trim()
                    .to_string()
            };
            (read("x3d"), read("split"), read("power"))
        }
    }

    #[cfg(feature = "measure")]
    fn x3d(mode: X3dMode) -> Layer {
        Layer {
            x3d_mode: Some(mode),
            ..Layer::default()
        }
    }

    #[cfg(feature = "measure")]
    /// An override of connection `owner`, held for `ttl` seconds from second `at`.
    fn hold(
        f: &mut Fixture,
        key: &str,
        layer: Layer,
        owner: u64,
        at: u64,
        ttl: u64,
    ) -> Result<BTreeMap<String, Option<String>>, OverrideRefused> {
        let now = f.start + Duration::from_secs(at);
        f.daemon
            .set_override(
                key,
                layer,
                serde_json::json!({}),
                owner,
                1000,
                Duration::from_secs(ttl),
                now,
            )
            .map(|(_, wants)| wants)
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_has_its_way_until_it_is_cleared_then_the_profile_applies_again() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        // a game that does not run cannot be overridden
        assert_eq!(
            hold(&mut f, "427520", x3d(X3dMode::Frequency), 7, 0, 60),
            Err(OverrideRefused::NotRunning)
        );

        let wants = hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 1, 60).unwrap();
        assert_eq!(
            wants,
            BTreeMap::from([(knobs::X3D_MODE.to_string(), Some("frequency".to_string()))])
        );
        f.tick_at(1);
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));
        let status = f.daemon.status();
        let held = status.games[0].temporary.as_ref().unwrap();
        assert_eq!(held.describe, "x3d_mode=frequency");
        assert_eq!(held.uid, 1000);
        // the value to return to is still the one from before the game
        assert_eq!(
            status.settings[knobs::X3D_MODE].restore.as_deref(),
            Some("frequency")
        );
        // the profile the game has is unchanged; the override is beside it
        assert_eq!(
            status.games[0].profile,
            "x3d_mode=cache, split-lock mitigation off, performance profile"
        );

        // the same connection switches back and forth
        hold(&mut f, "wow.exe", x3d(X3dMode::Cache), 7, 2, 60).unwrap();
        f.tick_at(2);
        assert_eq!(f.settings().0, "cache");
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 3, 60).unwrap();
        f.tick_at(3);
        assert_eq!(f.settings().0, "frequency");

        assert_eq!(f.daemon.clear_override(None, 7), ["wow.exe"]);
        f.tick_at(4);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert!(f.daemon.status().games[0].temporary.is_none());
        // and after the game everything is as before it
        end_proc(&f.proc(), 502);
        f.tick_at(10);
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_sets_the_priorities_cores_and_weight_of_its_game() {
        use crate::tasks::{Memory, NICE, PIN_CORES};
        use crate::weight::{Memory as Units, Weights, NOT_SET};
        let mut f = Fixture::new(CONFIG);
        let memory = Memory::default();
        let mut tasks = Tasks::with_threads(f.proc(), Box::new(memory.clone()), None, false);
        tasks.set_cores(CoreSets {
            cache: Ok("0-7".parse().unwrap()),
            performance: Err("no hybrid".to_string()),
            online: Some("0-31".parse().unwrap()),
        });
        f.daemon.set_tasks(tasks);
        let units = Units::default();
        f.daemon.set_weights(Weights::with_systemd(
            f.proc(),
            f.dir.path().join("cgroup"),
            Box::new(units.clone()),
            None,
            false,
        ));
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        fs::write(
            f.proc().join("502/cgroup"),
            "0::/system.slice/gc-wow.service\n",
        )
        .unwrap();
        fs::create_dir_all(f.dir.path().join("cgroup/system.slice/gc-wow.service")).unwrap();
        f.tick_at(0);
        assert_eq!(memory.get(NICE, 502), "0");
        let layer = Layer {
            nice: Some(crate::profile::Nice::Value(-5)),
            pin_cores: Some(crate::profile::PinCores::Cache),
            cpu_weight: Some(crate::profile::CpuWeight::Value(500)),
            ..Layer::default()
        };
        // what the daemon gives them, so that the measurement can wait for it: the CPUs
        let wants = hold(&mut f, "wow.exe", layer, 7, 1, 60).unwrap();
        assert_eq!(
            wants,
            BTreeMap::from([
                (CPU_WEIGHT.to_string(), Some("500".to_string())),
                (NICE.to_string(), Some("-5".to_string())),
                (PIN_CORES.to_string(), Some("0-7".to_string())),
            ])
        );
        f.tick_at(1);
        assert_eq!(memory.get(NICE, 502), "-5");
        assert_eq!(memory.get(PIN_CORES, 502), "0-7");
        assert_eq!(units.get("gc-wow.service"), "500");
        let status = f.daemon.status();
        assert_eq!(
            status.games[0].settings[PIN_CORES].set.as_deref(),
            Some("0-7")
        );
        assert!(status.games[0]
            .temporary
            .as_ref()
            .unwrap()
            .describe
            .contains("pin_cores=cache"));
        // "keep" puts the value from before back; the override ends, the profile applies again
        let keep = Layer {
            nice: Some(crate::profile::Nice::Keep),
            ..Layer::default()
        };
        assert_eq!(hold(&mut f, "wow.exe", keep, 7, 2, 60).unwrap()[NICE], None);
        f.tick_at(2);
        assert_eq!(memory.get(NICE, 502), "0");
        f.daemon.clear_override(None, 7);
        f.tick_at(3);
        assert_eq!(memory.get(PIN_CORES, 502), "0-31");
        assert_eq!(units.get("gc-wow.service"), NOT_SET);
        // cores the machine lacks are refused before anything is switched
        let p_cores = Layer {
            pin_cores: Some(crate::profile::PinCores::PCores),
            ..Layer::default()
        };
        match hold(&mut f, "wow.exe", p_cores, 7, 4, 60) {
            Err(OverrideRefused::NotWritten(why)) => {
                assert!(why[PIN_CORES].contains("no hybrid"), "{why:?}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_ends_with_its_connection_its_time_its_game_and_the_daemon() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);

        // the connection closes (the client was interrupted)
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 0, 60).unwrap();
        f.tick_at(1);
        assert_eq!(f.settings().0, "frequency");
        assert!(!f.daemon.connection_closed(8));
        assert!(f.daemon.connection_closed(7));
        f.tick_at(2);
        assert_eq!(f.settings().0, "cache");

        // its time runs out
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 2, 10).unwrap();
        f.tick_at(11);
        assert_eq!(f.settings().0, "frequency");
        f.tick_at(12);
        assert_eq!(f.settings().0, "cache");
        assert!(f.daemon.status().games[0].temporary.is_none());

        // the daemon is restarted: the override is not taken over, the profile applies
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 12, 60).unwrap();
        f.tick_at(13);
        assert_eq!(f.settings().0, "frequency");
        f.restart_at(14, CONFIG);
        // the old daemon put everything back on its way out
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));
        f.tick_at(15);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert!(f.daemon.status().games[0].temporary.is_none());

        // the game ends: the override with it, and the next run of the game gets its profile
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 9, 15, 60).unwrap();
        f.tick_at(16);
        end_proc(&f.proc(), 502);
        f.tick_at(22);
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));
        fake_proc(&f.proc(), 503, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(23);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert!(f.daemon.status().games[0].temporary.is_none());
    }

    #[cfg(feature = "measure")]
    /// scx_loader as far as modes go: scx_bpfland has no gaming mode and runs in auto then.
    struct NoGamingForBpfland(FileKnob);

    #[cfg(feature = "measure")]
    impl Knob for NoGamingForBpfland {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn instead(&mut self, value: &str) -> Option<(String, String)> {
            (value == "scx_bpfland/gaming").then(|| {
                (
                    "scx_bpfland/auto".to_string(),
                    "scx_bpfland has no gaming mode in scx_loader, so it runs in auto".to_string(),
                )
            })
        }
    }

    #[cfg(feature = "measure")]
    #[test]
    fn a_sched_ext_mode_the_scheduler_lacks_is_no_value_to_measure() {
        let dir = TempDir::new("daemon-scx-override");
        let sys = dir.path().join("sys");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::write(sys.join("sched"), "none").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::SCHED_EXT.to_string(),
            Box::new(NoGamingForBpfland(FileKnob::file(sys.join("sched")))),
        )];
        let start = Instant::now();
        let mut f = Fixture {
            daemon: daemon_with(knobs, dir.path(), SCX, start),
            dir,
            start,
        };
        fake_proc(&f.proc(), 500, &[r"C:\lavd.exe"]);
        f.tick_at(0);
        let scheduler = |name: &str, mode: ScxMode| Layer {
            scx_scheduler: Some(ScxScheduler::Named(name.to_string())),
            scx_mode: Some(mode),
            ..Layer::default()
        };
        // it would run as auto: refused, with scx_loader's reason
        let refused = hold(
            &mut f,
            "lavd.exe",
            scheduler("scx_bpfland", ScxMode::Gaming),
            7,
            1,
            60,
        );
        assert_eq!(
            refused,
            Err(OverrideRefused::NotWritten(BTreeMap::from([(
                knobs::SCHED_EXT.to_string(),
                "scx_bpfland has no gaming mode in scx_loader, so it runs in auto".to_string()
            )])))
        );
        // a mode the scheduler has is a value
        let wants = hold(
            &mut f,
            "lavd.exe",
            scheduler("scx_bpfland", ScxMode::Auto),
            7,
            1,
            60,
        );
        assert_eq!(
            wants.unwrap()[knobs::SCHED_EXT].as_deref(),
            Some("scx_bpfland/auto")
        );
        f.tick_at(2);
        let set = fs::read_to_string(f.dir.path().join("sys/sched")).unwrap();
        assert_eq!(set.trim(), "scx_bpfland/auto");
    }

    #[cfg(feature = "measure")]
    #[test]
    fn another_connection_has_to_wait_and_gamemode_keeps_overrides_out() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 0, 60).unwrap();
        let other = hold(&mut f, "wow.exe", x3d(X3dMode::Cache), 8, 0, 60);
        assert!(
            matches!(&other, Err(OverrideRefused::Busy(why)) if why.contains("uid 1000")),
            "{other:?}"
        );
        // clearing by game is for anyone who may write, whoever set it
        assert_eq!(f.daemon.clear_override(Some("wow.exe"), 8), ["wow.exe"]);
        assert!(hold(&mut f, "wow.exe", x3d(X3dMode::Cache), 8, 0, 60).is_ok());
        f.daemon.clear_override(None, 8);

        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(1);
        let refused = hold(&mut f, "wow.exe", x3d(X3dMode::Frequency), 7, 1, 60);
        assert!(
            matches!(&refused, Err(OverrideRefused::Busy(why)) if why.contains("GameMode")),
            "{refused:?}"
        );
    }

    #[cfg(feature = "measure")]
    #[test]
    fn keep_in_an_override_puts_the_value_from_before_the_games_back() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        hold(
            &mut f,
            "wow.exe",
            Layer {
                x3d_mode: Some(X3dMode::Keep),
                disable_split_lock: Some(false),
                ..Layer::default()
            },
            7,
            0,
            60,
        )
        .map(|wants| {
            assert_eq!(wants[knobs::X3D_MODE], None);
            assert_eq!(wants[knobs::SPLIT_LOCK], None);
        })
        .unwrap();
        f.tick_at(1);
        // as if no game wanted them; the power profile stays the game's
        assert_eq!(f.settings(), triple("frequency", "1", "performance"));
        f.daemon.clear_override(None, 7);
        f.tick_at(2);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_wins_over_another_game_and_free_settings_take_part() {
        let mut f = Fixture::with_free(FREE);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(1);
        // the first game decides transparent huge pages ...
        assert_eq!(f.free(), pair("always", "0"));
        // ... unless the second one is measured
        let layer = Layer {
            free: BTreeMap::from([
                (THP.to_string(), Some("madvise".to_string())),
                (COMPACTION.to_string(), None),
            ]),
            ..Layer::default()
        };
        let wants = hold(&mut f, "second.exe", layer, 7, 1, 60).unwrap();
        assert_eq!(wants[THP].as_deref(), Some("madvise"));
        // "keep" leaves the game's own wish out; the second game asks for none
        assert_eq!(wants[COMPACTION], None);
        f.tick_at(2);
        assert_eq!(f.free(), pair("madvise", "20"));
        f.daemon.connection_closed(7);
        f.tick_at(3);
        assert_eq!(f.free(), pair("always", "0"));
    }

    const THP: &str = "/sys/kernel/mm/transparent_hugepage/enabled";
    const COMPACTION: &str = "vm.compaction_proactiveness";

    /// Free settings only: one sysctl for every game, one sysfs file per game.
    const FREE: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "keep"
        disable_split_lock = false
        power_profile = "keep"
        [default.sysctl]
        "vm.compaction_proactiveness" = 0
        [games."first.exe".sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "always"
        [games."second.exe".sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "never"
        [games."second.exe".sysctl]
        "vm.compaction_proactiveness" = "keep"
    "#;

    impl Fixture {
        /// A fixture whose fake system also has the files of the free settings in `FREE`.
        fn with_free(config: &str) -> Fixture {
            let dir = TempDir::new("daemon-free");
            let free = dir.path().join("free");
            fs::create_dir_all(free.join("sys/kernel/mm/transparent_hugepage")).unwrap();
            fs::create_dir_all(free.join("proc/sys/vm")).unwrap();
            fs::write(free.join("sys").join(&THP[5..]), "always [madvise] never\n").unwrap();
            fs::write(free.join("proc/sys/vm/compaction_proactiveness"), "20\n").unwrap();
            let sys = dir.path().join("sys");
            fs::create_dir_all(dir.path().join("proc")).unwrap();
            fs::create_dir_all(&sys).unwrap();
            for (file, value) in [("x3d", "frequency"), ("split", "1"), ("power", "balanced")] {
                fs::write(sys.join(file), value).unwrap();
            }
            let start = Instant::now();
            let daemon = start_daemon(dir.path(), config, start);
            Fixture { dir, daemon, start }
        }

        /// Transparent huge pages and compaction proactiveness as the fake system has them.
        fn free(&self) -> (String, String) {
            let free = self.dir.path().join("free");
            let read = |path: PathBuf| crate::free::shown(&fs::read_to_string(path).unwrap());
            (
                read(free.join("sys").join(&THP[5..])),
                read(free.join("proc/sys/vm/compaction_proactiveness")),
            )
        }
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    #[test]
    fn a_free_setting_this_machine_lacks_is_marked_in_the_games_line() {
        let config =
            format!("{FREE}\n        [games.\"third.exe\".sysctl]\n        \"vm.not_here\" = 1\n");
        let mut f = Fixture::with_free(&config);
        fake_proc(&f.proc(), 503, &[r"C:\third.exe"]);
        f.tick_at(0);
        let line = f.daemon.status().games[0].profile.clone();
        assert!(
            line.contains("vm.not_here=1 (not available here, not written)"),
            "{line}"
        );
        // what the machine has is named as applied
        assert!(line.contains("vm.compaction_proactiveness=0,"), "{line}");
        assert!(!line.contains("compaction_proactiveness=0 ("), "{line}");
        assert_eq!(f.free(), pair("madvise", "0"));
    }

    #[test]
    fn a_free_setting_goes_to_the_game_that_started_first_and_back_after_the_last() {
        let mut f = Fixture::with_free(FREE);
        f.tick_at(0);
        assert_eq!(f.free(), pair("madvise", "20"));
        // idle, the settings the configuration names are listed with nothing to restore
        let status = f.daemon.status();
        assert_eq!(status.settings[THP].set, None);
        assert_eq!(status.settings[COMPACTION].restore, None);

        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(1);
        assert_eq!(f.free(), pair("always", "0"));
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(2);
        // the second game wants other values, the first one keeps its own
        assert_eq!(f.free(), pair("always", "0"));
        let status = f.daemon.status();
        assert_eq!(status.settings[THP].set.as_deref(), Some("always"));
        assert_eq!(status.settings[THP].restore.as_deref(), Some("madvise"));
        assert_eq!(status.settings[COMPACTION].restore.as_deref(), Some("20"));
        assert!(
            status.games[0]
                .profile
                .contains("vm.compaction_proactiveness=0"),
            "{}",
            status.games[0].profile
        );

        // the first game ends: the second one's wishes, and it keeps compaction as it was
        end_proc(&f.proc(), 500);
        f.tick_at(3);
        assert_eq!(f.free(), pair("never", "20"));
        end_proc(&f.proc(), 501);
        f.tick_at(4);
        assert_eq!(f.free(), pair("madvise", "20"));
        assert!(!f.dir.path().join("restore.json").exists());
    }

    const SCRUB: &str = "btrfs-scrub@-.service";
    const NIX: &str = "nix-daemon.service";

    /// Units only: the first game pauses a scrub and the package builds, the second the scrub.
    const UNITS: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "keep"
        disable_split_lock = false
        power_profile = "keep"
        [games."first.exe".units]
        "btrfs-scrub@-.service" = "frozen"
        "nix-daemon.service" = "stopped"
        [games."second.exe".units]
        "btrfs-scrub@-.service" = "frozen"
    "#;

    impl Fixture {
        /// A fixture with a stand-in for systemctl and two running units.
        fn with_units(config: &str) -> Fixture {
            let dir = TempDir::new("daemon-units");
            crate::units::tests::fake_systemctl(dir.path());
            crate::units::tests::fake_unit(dir.path(), SCRUB, "active");
            crate::units::tests::fake_unit(dir.path(), NIX, "active");
            let sys = dir.path().join("sys");
            fs::create_dir_all(dir.path().join("proc")).unwrap();
            fs::create_dir_all(&sys).unwrap();
            for (file, value) in [("x3d", "frequency"), ("split", "1"), ("power", "balanced")] {
                fs::write(sys.join(file), value).unwrap();
            }
            let start = Instant::now();
            let daemon = start_daemon(dir.path(), config, start);
            Fixture { dir, daemon, start }
        }

        /// The scrub's freezer state and whether the package builds run.
        fn units(&self) -> (String, String) {
            let value = |name, file| crate::units::tests::unit_value(self.dir.path(), name, file);
            (value(SCRUB, "freezer"), value(NIX, "active"))
        }
    }

    #[test]
    fn a_unit_goes_on_only_once_the_last_game_that_wanted_it_has_ended() {
        let mut f = Fixture::with_units(UNITS);
        f.tick_at(0);
        assert_eq!(f.units(), pair("running", "active"));
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(1);
        assert_eq!(f.units(), pair("frozen", "inactive"));
        let status = f.daemon.status();
        assert_eq!(status.settings[SCRUB].set.as_deref(), Some("frozen"));
        assert_eq!(status.settings[SCRUB].restore.as_deref(), Some("running"));
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(2);
        end_proc(&f.proc(), 500);
        f.tick_at(3);
        // the builds go on, the scrub waits for the second game
        assert_eq!(f.units(), pair("frozen", "active"));
        end_proc(&f.proc(), 501);
        f.tick_at(4);
        assert_eq!(f.units(), pair("running", "active"));
        assert!(!f.dir.path().join("restore.json").exists());
    }

    #[test]
    fn paused_units_are_continued_by_a_restart_and_paused_again_for_the_game() {
        let mut f = Fixture::with_units(UNITS);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        assert_eq!(f.units(), pair("frozen", "inactive"));
        // systemctl restart gamecore: everything back, then paused again for the running game
        f.daemon.shutdown();
        assert_eq!(f.units(), pair("running", "active"));
        f.daemon = start_daemon(f.dir.path(), UNITS, f.start + Duration::from_secs(5));
        f.tick_at(6);
        assert_eq!(f.units(), pair("frozen", "inactive"));

        // kill -9: nothing is put back, the next daemon finds it in restore.json
        let calls_before = crate::units::tests::calls(f.dir.path()).len();
        f.daemon = start_daemon(f.dir.path(), UNITS, f.start + Duration::from_secs(10));
        let calls = crate::units::tests::calls(f.dir.path());
        assert!(
            calls[calls_before..]
                .iter()
                .any(|call| call.starts_with("thaw")),
            "{calls:?}"
        );
        assert_eq!(f.units(), pair("running", "active"));
        f.tick_at(11);
        assert_eq!(f.units(), pair("frozen", "inactive"));
        end_proc(&f.proc(), 500);
        f.tick_at(12);
        assert_eq!(f.units(), pair("running", "active"));
    }

    #[test]
    fn the_idle_inhibitor_is_held_while_one_game_wants_it() {
        let config = r#"
            grace = 0
            min_uid = 0
            [default]
            x3d_mode = "keep"
            disable_split_lock = false
            power_profile = "keep"
            [games."pad.exe"]
            inhibit_idle = true
            [games."mouse.exe"]
        "#;
        let mut f = Fixture::new(config);
        let idle = f.dir.path().join("sys/idle");
        fs::write(&idle, "off").unwrap();
        let mut knobs = fake_knobs(f.dir.path(), true);
        knobs.push((
            knobs::IDLE_INHIBITOR.to_string(),
            Box::new(FileKnob::file(&idle)),
        ));
        f.daemon = daemon_with(knobs, f.dir.path(), config, f.start);
        let read = || fs::read_to_string(&idle).unwrap();
        fake_proc(&f.proc(), 500, &[r"C:\mouse.exe"]);
        f.tick_at(0);
        assert_eq!(read(), "off");
        fake_proc(&f.proc(), 501, &[r"C:\pad.exe"]);
        f.tick_at(1);
        assert_eq!(read(), "on");
        assert!(f
            .daemon
            .status()
            .games
            .iter()
            .any(|g| g.profile == "no screen blanking"));
        end_proc(&f.proc(), 501);
        f.tick_at(2);
        assert_eq!(read(), "off");
    }

    #[test]
    fn of_two_games_started_in_reverse_order_the_other_one_decides() {
        let mut f = Fixture::with_free(FREE);
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(0);
        assert_eq!(f.free(), pair("never", "20"));
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(1);
        // the file stays with the game that was first; the sysctl only the newer one wants
        assert_eq!(f.free(), pair("never", "0"));
    }

    #[test]
    fn a_reload_changes_only_what_changed_and_restores_what_is_no_longer_named() {
        let mut f = Fixture::with_free(FREE);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        assert_eq!(f.free(), pair("always", "0"));

        // another value for the sysctl; the file is no longer named at all
        let next = r#"
            grace = 0
            min_uid = 0
            [default]
            x3d_mode = "keep"
            disable_split_lock = false
            power_profile = "keep"
            [default.sysctl]
            "vm.compaction_proactiveness" = 5
            [games."first.exe"]
        "#;
        f.daemon.set_config(Config::parse(next).unwrap());
        f.tick_at(1);
        assert_eq!(f.free(), pair("madvise", "5"));
        let status = f.daemon.status();
        // the value to restore is still the one from before the game
        assert_eq!(status.settings[COMPACTION].restore.as_deref(), Some("20"));
        assert!(!status.settings.contains_key(THP), "{:?}", status.settings);

        end_proc(&f.proc(), 500);
        f.tick_at(2);
        assert_eq!(f.free(), pair("madvise", "20"));
    }

    #[test]
    fn a_restarted_daemon_takes_free_settings_over_with_the_order_of_the_games() {
        let mut f = Fixture::with_free(FREE);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        // both found by the same scan: the order of the scan decides, here by key
        f.tick_at(0);
        assert_eq!(f.free(), pair("always", "0"));
        f.restart_at(5, FREE);
        assert_eq!(f.free(), pair("madvise", "20"));
        f.tick_at(6);
        assert_eq!(f.free(), pair("always", "0"));
        end_proc(&f.proc(), 500);
        f.tick_at(7);
        assert_eq!(f.free(), pair("never", "20"));
    }

    #[test]
    fn free_settings_left_by_a_killed_daemon_are_restored_even_when_no_longer_named() {
        let mut f = Fixture::with_free(FREE);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        assert_eq!(f.free(), pair("always", "0"));
        // kill -9: no shutdown; the game ends meanwhile and the configuration loses the file
        end_proc(&f.proc(), 500);
        let config =
            "grace = 0\nmin_uid = 0\n[default.sysctl]\n\"vm.compaction_proactiveness\" = 0";
        f.daemon = start_daemon(f.dir.path(), config, f.start + Duration::from_secs(5));
        assert_eq!(f.free(), pair("madvise", "20"));
        f.tick_at(6);
        assert_eq!(f.free(), pair("madvise", "20"));
        assert!(!f.daemon.status().settings.contains_key(THP));
    }

    /// Two games, each with its own way to the scheduler of one disk.
    const SAME_FILE: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "keep"
        disable_split_lock = false
        power_profile = "keep"
        [games."first.exe".sysfs]
        "/sys/block/sda/queue/scheduler" = "none"
        [games."second.exe".sysfs]
        "/sys/class/block/sda/queue/scheduler" = "kyber"
    "#;
    const SCHEDULER: &str = "/sys/devices/pci0/block/sda/queue/scheduler";

    impl Fixture {
        /// `with_free`, and a disk whose scheduler is reached by `/sys/block` and
        /// `/sys/class/block` as well as by its device.
        fn with_disk(config: &str) -> Fixture {
            let mut f = Fixture::with_free(config);
            let sys = f.dir.path().join("free/sys");
            let queue = sys.join(&SCHEDULER[5..]).parent().unwrap().to_path_buf();
            fs::create_dir_all(&queue).unwrap();
            fs::write(queue.join("scheduler"), "[mq-deadline] kyber none\n").unwrap();
            fs::create_dir_all(sys.join("block")).unwrap();
            fs::create_dir_all(sys.join("class/block")).unwrap();
            std::os::unix::fs::symlink("../devices/pci0/block/sda", sys.join("block/sda")).unwrap();
            std::os::unix::fs::symlink("../../devices/pci0/block/sda", sys.join("class/block/sda"))
                .unwrap();
            // the files came after the start: as a reload would see them
            f.daemon.set_config(Config::parse(config).unwrap());
            f
        }

        fn scheduler(&self) -> String {
            let file = self.dir.path().join("free/sys").join(&SCHEDULER[5..]);
            crate::free::shown(&fs::read_to_string(file).unwrap())
        }

        /// The settings the daemon left a value to put back for, by name.
        fn to_restore(&self) -> Vec<String> {
            // the file goes once nothing is left to put back
            let Ok(text) = fs::read_to_string(self.dir.path().join("restore.json")) else {
                return Vec::new();
            };
            let left: BTreeMap<String, serde_json::Value> = serde_json::from_str(&text).unwrap();
            left.into_keys().collect()
        }
    }

    #[test]
    fn names_that_lead_to_one_file_are_one_setting_and_the_first_game_keeps_it() {
        let mut f = Fixture::with_disk(SAME_FILE);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        assert_eq!(f.scheduler(), "none");
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(1);
        assert_eq!(f.scheduler(), "none", "the first game keeps the file");
        // one setting, by the file's own name, with the value from before the first game
        let status = f.daemon.status();
        assert_eq!(
            status.settings[SCHEDULER].restore.as_deref(),
            Some("mq-deadline")
        );
        assert!(!status
            .settings
            .contains_key("/sys/block/sda/queue/scheduler"));
        assert!(!status
            .settings
            .contains_key("/sys/class/block/sda/queue/scheduler"));
        assert_eq!(f.to_restore(), [SCHEDULER]);
        // the second game says why its value is not there
        let outdone = f.daemon.outdone("second.exe");
        let remark = &outdone["/sys/class/block/sda/queue/scheduler"];
        assert!(
            remark.starts_with("none of ") && remark.ends_with(" wins"),
            "{remark}"
        );

        end_proc(&f.proc(), 500);
        f.tick_at(2);
        assert_eq!(f.scheduler(), "kyber");
        assert_eq!(
            f.daemon.status().settings[SCHEDULER].restore.as_deref(),
            Some("mq-deadline"),
            "still the value from before any game"
        );
        end_proc(&f.proc(), 501);
        f.tick_at(3);
        assert_eq!(f.scheduler(), "mq-deadline");
        assert!(f.to_restore().is_empty());
    }

    #[test]
    fn a_killed_daemon_puts_a_file_back_once_whatever_name_set_it() {
        let mut f = Fixture::with_disk(SAME_FILE);
        fake_proc(&f.proc(), 501, &[r"C:\second.exe"]);
        f.tick_at(0);
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(1);
        assert_eq!(f.scheduler(), "kyber");
        assert_eq!(f.to_restore(), [SCHEDULER]);
        // kill -9; both games end meanwhile
        end_proc(&f.proc(), 500);
        end_proc(&f.proc(), 501);
        f.daemon = start_daemon(f.dir.path(), SAME_FILE, f.start + Duration::from_secs(5));
        assert_eq!(f.scheduler(), "mq-deadline");
        f.tick_at(6);
        assert_eq!(f.scheduler(), "mq-deadline");
        assert!(f.to_restore().is_empty());
    }

    #[test]
    fn a_free_setting_whose_file_cannot_be_written_is_not_available_here() {
        use std::os::unix::fs::PermissionsExt;
        let mut f = Fixture::with_free(FREE);
        let file = f
            .dir
            .path()
            .join("free/proc/sys/vm/compaction_proactiveness");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        fake_proc(&f.proc(), 500, &[r"C:\first.exe"]);
        f.tick_at(0);
        assert_eq!(f.free(), pair("always", "20"));
        let status = f.daemon.status();
        let skipped = status.settings[COMPACTION].skipped.as_ref().unwrap();
        assert_eq!(skipped.value, "0");
        assert!(
            skipped.reason.starts_with("not available here"),
            "{}",
            skipped.reason
        );
        assert_eq!(status.settings[COMPACTION].restore, None);
    }

    fn triple(a: &str, b: &str, c: &str) -> (String, String, String) {
        (a.to_string(), b.to_string(), c.to_string())
    }

    const IDLE: (&str, &str, &str) = ("frequency", "1", "balanced");

    #[test]
    fn unlisted_steam_game_gets_the_default_and_everything_returns_after_it_ends() {
        let mut f = Fixture::new(CONFIG);
        f.tick_at(0);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));

        fake_proc(
            &f.proc(),
            500,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=3493540",
                "--",
                "/games/tf3",
            ],
        );
        f.tick_at(3);
        assert_eq!(f.daemon.active_keys(), ["3493540"]);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        let status: Status =
            serde_json::from_str(&fs::read_to_string(f.dir.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(status.games[0].key, "3493540");
        assert_eq!(
            status.settings["x3d_mode"].restore.as_deref(),
            Some("frequency")
        );

        end_proc(&f.proc(), 500);
        // within the grace period the profile stays, e.g. while a game restarts itself
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        f.tick_at(9);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert!(!f.dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_game_that_is_gone_ends_when_its_grace_period_is_over() {
        // The scan that finds a game gone may come at any time: at once when a pidfd says
        // that its process ended. The game then ends when its grace period is over, and not
        // only with the regular scan after that.
        let mut f = Fixture::new("grace = 5\nmin_uid = 0\n[games.\"game.bin\"]");
        let start = f.start;
        let at = |seconds| start + Duration::from_secs(seconds);
        fake_proc(&f.proc(), 600, &["game.bin"]);
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["game.bin"]);
        // running: the regular scan is the next one
        assert_eq!(f.daemon.next_scan(at(0), at(3)), at(3));
        end_proc(&f.proc(), 600);
        f.tick_at(1);
        assert_eq!(f.daemon.active_keys(), ["game.bin"]);
        // gone since the scan at 0 s: it ends at 5 s, before the regular scan at 7 s
        assert_eq!(f.daemon.next_scan(at(1), at(4)), at(4));
        assert_eq!(f.daemon.next_scan(at(4), at(7)), at(5));
        f.tick_at(5);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.daemon.next_scan(at(5), at(8)), at(8));
    }

    #[test]
    fn without_pidfds_a_game_ends_with_the_scans_as_before() {
        // A daemon on a tree of its own has no pidfds to wait on (as where the kernel offers
        // none): the scans notice the end, after the grace period.
        let mut f = Fixture::new("grace = 0\nmin_uid = 0\n[games.\"game.bin\"]");
        fake_proc(&f.proc(), 610, &["game.bin"]);
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["game.bin"]);
        assert!(f.daemon.exit_fds().is_empty());
        end_proc(&f.proc(), 610);
        f.tick_at(3);
        assert!(f.daemon.active_keys().is_empty());
    }

    #[test]
    fn the_line_of_a_second_game_says_whose_value_wins() {
        let mut f = Fixture::new(
            r#"
            grace = 5
            min_uid = 0
            [games."Wow.exe"]
            name = "World of Warcraft"
            x3d_mode = "cache"
            power_profile = "performance"
            [games."lol.exe"]
            x3d_mode = "frequency"
            power_profile = "balanced"
            "#,
        );
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        fake_proc(&f.proc(), 503, &[r"C:\LoL\lol.exe"]);
        let ((), lines) = crate::log::kept(|| f.tick_at(1));
        let started = lines
            .iter()
            .find(|line| line.starts_with("game started: lol.exe"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        assert!(
            started.contains(
                "lol.exe (pid 503): x3d_mode=frequency (cache of World of Warcraft (wow.exe) \
                 wins), split-lock mitigation off, balanced profile (performance of World of \
                 Warcraft (wow.exe) wins); profile:"
            ),
            "{started}"
        );
        // and nothing was switched for it
        assert_eq!(f.settings().0, "cache");
        assert_eq!(f.settings().2, "performance");
        // the first game's line had nobody to give way to
        assert!(!f.daemon.status().games[0].profile.contains("wins"));
    }

    #[test]
    fn a_game_with_its_own_profile_gets_exactly_that() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            500,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=427520",
                "--",
                "factorio",
            ],
        );
        f.tick_at(0);
        // Factorio: clock instead of cache, split lock and power profile untouched
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));
        assert_eq!(f.daemon.status().games[0].name, "Factorio (Steam 427520)");
    }

    #[test]
    fn ignored_and_unlisted_programs_are_not_games() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            500,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=228980",
                "--",
                "redist",
            ],
        );
        fake_proc(
            &f.proc(),
            501,
            &[r"C:\Program Files (x86)\Battle.net\Battle.net.exe"],
        );
        f.tick_at(0);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_wine_game_is_found_by_its_exe_name() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            501,
            &[r"C:\Program Files (x86)\Battle.net\Battle.net.exe"],
        );
        fake_proc(
            &f.proc(),
            502,
            &[
                r"C:\Program Files (x86)\World of Warcraft\_forever_\Wow.exe",
                "-launcherlogin",
            ],
        );
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["wow.exe"]);
        assert_eq!(
            f.daemon.status().games[0].name,
            "World of Warcraft (wow.exe)"
        );
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
    }

    #[test]
    fn two_games_at_once_share_the_settings_until_the_last_one_ends() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            500,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=427520",
                "--",
                "factorio",
            ],
        );
        f.tick_at(0);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(3);
        // the cache wins over the clock; WoW also wants split lock off and performance
        assert_eq!(f.settings(), triple("cache", "0", "performance"));

        end_proc(&f.proc(), 502);
        f.tick_at(10);
        // only Factorio is left: back to its profile, not to idle
        assert_eq!(f.daemon.active_keys(), ["427520"]);
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));

        end_proc(&f.proc(), 500);
        f.tick_at(20);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    const POWER: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "keep"
        disable_split_lock = false
        power_profile = "keep"
        [games."quiet.exe"]
        [games."saver.exe"]
        power_profile = "power-saver"
        [games."even.exe"]
        power_profile = "balanced"
        [games."fast.exe"]
        power_profile = "performance"
    "#;

    #[test]
    fn of_several_games_the_strongest_power_profile_wins_and_it_returns_after_the_last() {
        let mut f = Fixture::new(POWER);
        // the desktop is on a profile of its own choosing
        write_setting(&f, "power", "idle");
        let power = |f: &Fixture| f.settings().2;
        let proc = f.proc();
        let game = |pid: u32, name: &str| fake_proc(&proc, pid, &[&format!(r"C:\{name}.exe")]);

        // a game that keeps the profile asks for nothing
        game(10, "quiet");
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["quiet.exe"]);
        assert_eq!(power(&f), "idle");
        assert_eq!(f.daemon.status().settings["power_profile"].set, None);

        game(11, "saver");
        f.tick_at(3);
        assert_eq!(power(&f), "power-saver");
        game(12, "even");
        f.tick_at(6);
        assert_eq!(power(&f), "balanced", "balanced over power-saver");
        game(13, "fast");
        f.tick_at(9);
        assert_eq!(power(&f), "performance", "performance over both");
        let status = f.daemon.status();
        let setting = &status.settings["power_profile"];
        assert_eq!(setting.set.as_deref(), Some("performance"));
        assert_eq!(setting.restore.as_deref(), Some("idle"));

        // the strongest of those that are left, each time
        end_proc(&f.proc(), 13);
        f.tick_at(12);
        assert_eq!(power(&f), "balanced");
        end_proc(&f.proc(), 12);
        f.tick_at(15);
        assert_eq!(power(&f), "power-saver");
        // the last one that asks for a profile: back to the one from before the first
        end_proc(&f.proc(), 11);
        f.tick_at(18);
        assert_eq!(f.daemon.active_keys(), ["quiet.exe"]);
        assert_eq!(power(&f), "idle");
        assert_eq!(f.settings(), triple("frequency", "1", "idle"));
    }

    const SCX: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "keep"
        disable_split_lock = false
        power_profile = "keep"
        scx_mode = "gaming"
        [games."lavd.exe"]
        scx_scheduler = "scx_lavd"
        [games."bpf.exe"]
        scx_scheduler = "scx_bpfland"
        [games."plain.exe"]
        [games."also.exe"]
        scx_scheduler = "scx_lavd"
    "#;

    /// A daemon whose only setting is the sched_ext scheduler, in the file `sys/sched`.
    fn scx_daemon(dir: &TempDir, config: &str, start: Instant) -> Daemon {
        let sys = dir.path().join("sys");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::write(sys.join("sched"), "none").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::SCHED_EXT.to_string(),
            Box::new(SetOnce(FileKnob::file(sys.join("sched")))),
        )];
        daemon_with(knobs, dir.path(), config, start)
    }

    #[test]
    fn the_first_game_keeps_its_scheduler_and_a_later_wish_waits_for_it_to_end() {
        let dir = TempDir::new("daemon-scx");
        let start = Instant::now();
        let mut daemon = scx_daemon(&dir, SCX, start);
        let sched = || fs::read_to_string(dir.path().join("sys/sched")).unwrap();
        let proc = dir.path().join("proc");
        let game = |pid: u32, name: &str| fake_proc(&proc, pid, &[&format!(r"C:\{name}.exe")]);
        let at = |seconds: u64| start + Duration::from_secs(seconds);

        // a game that keeps the scheduler asks for nothing
        game(10, "plain");
        daemon.tick(at(0));
        assert_eq!(sched(), "none");
        assert_eq!(daemon.status().settings["sched_ext"].set, None);

        game(11, "lavd");
        daemon.tick(at(3));
        assert_eq!(sched(), "scx_lavd/gaming");
        // a later game with another scheduler waits; the running game is not switched under
        game(12, "bpf");
        daemon.tick(at(6));
        assert_eq!(sched(), "scx_lavd/gaming");
        // one with the same wish does not wait for anything
        game(13, "also");
        daemon.tick(at(9));
        let status = daemon.status();
        let setting = &status.settings["sched_ext"];
        assert_eq!(setting.set.as_deref(), Some("scx_lavd/gaming"));
        assert_eq!(setting.restore.as_deref(), Some("none"));
        assert_eq!(
            setting.waiting,
            [Waiting {
                key: "bpf.exe".to_string(),
                name: "bpf.exe".to_string(),
                value: "scx_bpfland/gaming".to_string(),
            }]
        );
        let file: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(
            file["settings"]["sched_ext"]["waiting"][0]["value"],
            "scx_bpfland/gaming"
        );

        // the first game ends: the next one in the order they started has its way
        end_proc(&proc, 11);
        daemon.tick(at(12));
        assert_eq!(sched(), "scx_bpfland/gaming");
        assert_eq!(
            daemon.status().settings["sched_ext"].waiting[0].key,
            "also.exe"
        );
        end_proc(&proc, 12);
        daemon.tick(at(15));
        assert_eq!(sched(), "scx_lavd/gaming");
        assert!(daemon.status().settings["sched_ext"].waiting.is_empty());
        // the last one that asks: back to no scheduler, as before the first
        end_proc(&proc, 13);
        daemon.tick(at(18));
        assert_eq!(daemon.active_keys(), ["plain.exe"]);
        assert_eq!(sched(), "none");
    }

    #[test]
    fn a_scheduler_set_for_a_game_follows_a_reload_and_survives_a_restart_of_the_daemon() {
        let dir = TempDir::new("daemon-scx-reload");
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut daemon = scx_daemon(&dir, SCX, start);
        let sched_file = dir.path().join("sys/sched");
        let sched = || fs::read_to_string(&sched_file).unwrap();
        // the desktop runs a scheduler of its own
        fs::write(&sched_file, "scx_rusty/auto").unwrap();
        let proc = dir.path().join("proc");
        fake_proc(&proc, 11, &[r"C:\lavd.exe"]);
        daemon.tick(at(0));
        assert_eq!(sched(), "scx_lavd/gaming");

        // only the mode changes: the scheduler is switched while the game runs
        let lowlatency = SCX.replace("scx_mode = \"gaming\"", "scx_mode = \"lowlatency\"");
        daemon.set_config(Config::parse(&lowlatency).unwrap());
        daemon.tick(at(1));
        assert_eq!(sched(), "scx_lavd/lowlatency");
        // none: the kernel's own scheduler while the game runs
        let none = SCX.replace(
            "scx_scheduler = \"scx_lavd\"\n        [games.\"bpf.exe\"]",
            "scx_scheduler = \"none\"\n        [games.\"bpf.exe\"]",
        );
        assert_ne!(none, SCX);
        daemon.set_config(Config::parse(&none).unwrap());
        daemon.tick(at(2));
        assert_eq!(sched(), "none");
        assert_eq!(
            daemon.status().settings["sched_ext"].restore.as_deref(),
            Some("scx_rusty/auto")
        );

        // the daemon is killed with the game running: the next one puts back what was there
        // before the game, takes the game over and sets its wish again
        drop(daemon);
        let mut next = scx_daemon_keep(&dir, &none, at(3));
        assert_eq!(sched(), "scx_rusty/auto", "restored on start");
        next.tick(at(3));
        assert_eq!(next.active_keys(), ["lavd.exe"]);
        assert_eq!(sched(), "none");
        end_proc(&proc, 11);
        next.tick(at(4));
        assert_eq!(sched(), "scx_rusty/auto");
    }

    /// The sched_ext scheduler in the file `sys/sched`, where scx_pandemonium has no mode but
    /// auto (as in scx_loader).
    struct NoModes(SetOnce);

    impl Knob for NoModes {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
        fn instead(&mut self, value: &str) -> Option<(String, String)> {
            let mode = value.strip_prefix("scx_pandemonium/")?;
            (mode != "auto").then(|| {
                (
                    "scx_pandemonium/auto".to_string(),
                    format!("scx_pandemonium has no {mode} mode in scx_loader, so it runs in auto"),
                )
            })
        }
    }

    #[test]
    fn an_inherited_mode_the_scheduler_does_not_have_is_set_as_auto_and_said() {
        let dir = TempDir::new("daemon-scx-modes");
        let sys = dir.path().join("sys");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::write(sys.join("sched"), "scx_lavd/server").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::SCHED_EXT.to_string(),
            Box::new(NoModes(SetOnce(FileKnob::file(sys.join("sched"))))),
        )];
        // [default] wants scx_lavd in gaming; the game names a scheduler only
        let config = r#"
            grace = 0
            min_uid = 0
            [default]
            x3d_mode = "keep"
            disable_split_lock = false
            power_profile = "keep"
            scx_scheduler = "scx_lavd"
            scx_mode = "gaming"
            [games."pan.exe"]
            scx_scheduler = "scx_pandemonium"
        "#;
        let start = Instant::now();
        let mut daemon = daemon_with(knobs, dir.path(), config, start);
        let sched = || fs::read_to_string(sys.join("sched")).unwrap();
        fake_proc(&dir.path().join("proc"), 11, &[r"C:\pan.exe"]);
        daemon.tick(start);
        assert_eq!(sched(), "scx_pandemonium/auto");
        let status = daemon.status();
        let setting = &status.settings["sched_ext"];
        assert_eq!(setting.set.as_deref(), Some("scx_pandemonium/auto"));
        assert_eq!(setting.restore.as_deref(), Some("scx_lavd/server"));
        assert_eq!(
            status.games[0].profile,
            "scx_pandemonium scheduler (gaming mode) (scx_pandemonium has no gaming mode in \
             scx_loader, so it runs in auto)"
        );
        // what was there before comes back as it was
        end_proc(&dir.path().join("proc"), 11);
        daemon.tick(start + Duration::from_secs(1));
        assert_eq!(sched(), "scx_lavd/server");
    }

    /// Like `scx_daemon`, over the files a previous daemon left in `dir`.
    fn scx_daemon_keep(dir: &TempDir, config: &str, start: Instant) -> Daemon {
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::SCHED_EXT.to_string(),
            Box::new(SetOnce(FileKnob::file(dir.path().join("sys/sched")))),
        )];
        daemon_with(knobs, dir.path(), config, start)
    }

    #[test]
    fn a_power_profile_the_machine_does_not_offer_is_a_remark_in_the_status() {
        let dir = TempDir::new("daemon");
        let sys = dir.path().join("sys");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::write(sys.join("power"), "balanced\n").unwrap();
        // a power-profiles-daemon without a performance profile
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::POWER_PROFILE.to_string(),
            Box::new(knobs::Only::new(
                Box::new(SetOnce(FileKnob::file(sys.join("power")))),
                &["balanced", "power-saver"],
                "only balanced and power-saver here",
            )),
        )];
        let start = Instant::now();
        let mut daemon = daemon_with(knobs, dir.path(), POWER, start);
        let power = || fs::read_to_string(sys.join("power")).unwrap();
        daemon.tick(start);
        assert_eq!(daemon.status().settings["power_profile"].skipped, None);

        fake_proc(&dir.path().join("proc"), 13, &[r"C:\fast.exe"]);
        daemon.tick(start + Duration::from_secs(3));
        // the game is looked after as usual, only this setting is passed over
        assert_eq!(daemon.active_keys(), ["fast.exe"]);
        assert_eq!(power(), "balanced\n");
        let status = daemon.status();
        let setting = &status.settings["power_profile"];
        assert_eq!((&setting.set, &setting.restore), (&None, &None));
        let skipped = setting.skipped.as_ref().expect("a remark");
        assert_eq!(skipped.value, "performance");
        assert_eq!(skipped.reason, "only balanced and power-saver here");
        let file: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(
            file["settings"]["power_profile"]["skipped"],
            serde_json::json!({"value": "performance", "reason": "only balanced and power-saver here"})
        );

        // a second game with a profile that is there does not get its way: the strongest
        // wish stands, and nothing takes its place
        fake_proc(&dir.path().join("proc"), 11, &[r"C:\saver.exe"]);
        daemon.tick(start + Duration::from_secs(6));
        assert_eq!(power(), "balanced\n");
        end_proc(&dir.path().join("proc"), 13);
        daemon.tick(start + Duration::from_secs(9));
        assert_eq!(power(), "power-saver");
        assert_eq!(daemon.status().settings["power_profile"].skipped, None);

        end_proc(&dir.path().join("proc"), 11);
        daemon.tick(start + Duration::from_secs(12));
        assert_eq!(power(), "balanced");
        let file = fs::read_to_string(dir.path().join("status.json")).unwrap();
        assert!(!file.contains("skipped"), "{file}");
    }

    #[test]
    fn another_power_profile_for_a_running_game_is_switched_at_once() {
        let mut f = Fixture::new(POWER);
        fake_proc(&f.proc(), 13, &[r"C:\fast.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings().2, "performance");

        for (wanted, shown) in [
            ("power-saver", "power-saver"),
            ("balanced", "balanced"),
            ("performance", "performance"),
            // nothing wanted any more: what it was before the game
            ("keep", "balanced"),
        ] {
            let changed = POWER.replace(
                "power_profile = \"performance\"",
                &format!("power_profile = \"{wanted}\""),
            );
            f.daemon.set_config(Config::parse(&changed).unwrap());
            f.tick_at(1);
            assert_eq!(f.settings().2, shown, "{wanted}");
            assert_eq!(f.daemon.active_keys(), ["fast.exe"]);
        }
        // and the older spelling says the same as before
        let old = POWER.replace("power_profile = \"performance\"", "performance = true");
        f.daemon.set_config(Config::parse(&old).unwrap());
        f.tick_at(2);
        assert_eq!(f.settings().2, "performance");
        end_proc(&f.proc(), 13);
        f.tick_at(5);
        assert_eq!(f.settings().2, "balanced");
    }

    #[test]
    fn shutdown_restores_while_a_game_is_still_running() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            500,
            &["/steam/reaper", "SteamLaunch", "AppId=1", "--", "game"],
        );
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        f.daemon.shutdown();
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert!(!f.dir.path().join("status.json").exists());
    }

    #[test]
    fn an_app_steam_calls_a_tool_changes_nothing() {
        let mut f = Fixture::new(CONFIG);
        let cache = f.dir.path().join("home/.local/share/Steam/appcache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(
            cache.join("appinfo.vdf"),
            crate::steamapps::fixture::single(41, &[(250820, Some("Tool")), (1, Some("Game"))]),
        )
        .unwrap();
        let home = f.dir.path().join("home");
        f.daemon
            .set_steam_apps(SteamApps::with_homes(move |_| Some(home.clone())));
        // SteamVR, started by Steam like a game
        fake_proc(
            &f.proc(),
            500,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=250820",
                "--",
                "vrstartup.sh",
            ],
        );
        f.tick_at(0);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        // a game beside it is a game
        fake_proc(
            &f.proc(),
            501,
            &["/steam/reaper", "SteamLaunch", "AppId=1", "--", "game"],
        );
        f.tick_at(3);
        assert_eq!(f.daemon.active_keys(), ["1"]);
        // a game profile for the tool makes it a game, from the next look on
        f.daemon
            .set_config(Config::parse(&format!("{CONFIG}\n[games.250820]")).unwrap());
        f.tick_at(6);
        assert_eq!(f.daemon.active_keys(), ["1", "250820"]);
    }

    #[test]
    fn a_new_configuration_takes_effect_for_a_running_game() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(
            &f.proc(),
            500,
            &["/steam/reaper", "SteamLaunch", "AppId=1", "--", "game"],
        );
        f.tick_at(0);
        f.daemon.set_config(
            Config::parse("min_uid = 0\n[games.1]\nx3d_mode = \"keep\"\nperformance = false")
                .unwrap(),
        );
        // nothing is put back in between: the game keeps running under GameCore
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        f.tick_at(3);
        assert_eq!(f.daemon.active_keys(), ["1"]);
        assert_eq!(f.settings(), triple("frequency", "0", "balanced"));
        assert_eq!(
            f.daemon.status().games[0].profile,
            "split-lock mitigation off"
        );

        // what returns in the end is still the value from before the game
        end_proc(&f.proc(), 500);
        f.tick_at(20);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    /// A game with a start and a stop command that each leave one line per run.
    fn counting_config(out: &Path, extra: &str) -> String {
        format!(
            "grace = 0\nmin_uid = 0\n{extra}\n[games.\"game.bin\"]\nstart = 'echo start >> {0}.start'\nstop = 'echo stop >> {0}.stop'\n[games.7]\nstart = 'echo start >> {0}.start'\nstop = 'echo stop >> {0}.stop'\n",
            out.display()
        )
    }

    /// Long enough for a command that was started by mistake to leave its line.
    fn let_commands_finish() {
        std::thread::sleep(Duration::from_millis(300));
    }

    #[test]
    fn a_configuration_change_runs_no_start_or_stop_command() {
        let dir = TempDir::new("reconf");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(
            &f.proc(),
            700,
            &["/steam/reaper", "SteamLaunch", "AppId=7", "--", "seven"],
        );
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");

        f.daemon.set_config(
            Config::parse(&counting_config(&out, "[default]\nx3d_mode = \"keep\"")).unwrap(),
        );
        f.tick_at(1);
        assert_eq!(f.daemon.active_keys(), ["7"]);
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));
        let_commands_finish();
        assert!(
            !out.with_extension("stop").exists(),
            "the stop command ran on a configuration change"
        );
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start\n",
            "the start command ran again on a configuration change"
        );

        // the game's real end still runs the stop command, once
        end_proc(&f.proc(), 700);
        f.tick_at(2);
        wait_for_text(&out.with_extension("stop"), "stop\n");
    }

    #[test]
    fn a_program_that_is_no_game_any_more_is_dropped_without_its_stop_command() {
        let dir = TempDir::new("nogame");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(
            &f.proc(),
            700,
            &["/steam/reaper", "SteamLaunch", "AppId=7", "--", "seven"],
        );
        fake_proc(&f.proc(), 701, &["/opt/game/game.bin"]);
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["7", "game.bin"]);
        wait_for_text(&out.with_extension("start"), "start\nstart\n");

        // 7 is ignored from now on, game.bin is not listed any more; both keep running
        f.daemon
            .set_config(Config::parse("grace = 0\nmin_uid = 0\n[games.7]\nignore = true").unwrap());
        f.tick_at(1);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        f.tick_at(2);
        let_commands_finish();
        assert!(
            !out.with_extension("stop").exists(),
            "a stop command ran for a program that merely stopped being a game"
        );
    }

    #[test]
    fn status_shows_a_value_someone_else_changed_while_a_game_runs() {
        let mut f = Fixture::new(CONFIG);
        f.daemon = daemon_with(
            fake_knobs(f.dir.path(), false),
            f.dir.path(),
            CONFIG,
            f.start,
        );
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));

        // the user picks another power profile on the desktop; GameCore leaves that alone
        fs::write(f.dir.path().join("sys/power"), "power-saver").unwrap();
        f.tick_at(3);
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "0", "power-saver"));

        // what `gamecore status` does: the daemon's file plus a look at the settings
        let mut knobs = fake_knobs(f.dir.path(), false);
        let status = read_status(
            &f.dir.path().join("status.json"),
            knobs::read_all(&mut knobs),
        )
        .unwrap();
        let power = &status.settings["power_profile"];
        assert_eq!(power.current.as_deref(), Some("power-saver"));
        assert_eq!(power.restore.as_deref(), Some("balanced"));
        assert_eq!(power.set.as_deref(), Some("performance"));
    }

    #[test]
    fn a_setting_without_effect_is_left_alone_until_the_hardware_says_otherwise() {
        let mut f = Fixture::new(CONFIG);
        // what `gamecore run` does at start with the result of the hardware detection
        f.daemon
            .leave_alone(BTreeSet::from([knobs::SPLIT_LOCK.to_string()]));
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "1", "performance"));
        // still listed, so that `gamecore status` can show its value and the reason
        let status: Status =
            serde_json::from_str(&fs::read_to_string(f.dir.path().join("status.json")).unwrap())
                .unwrap();
        let split = &status.settings["split_lock_mitigate"];
        assert_eq!(
            (split.set.as_deref(), split.restore.as_deref()),
            (None, None)
        );
        assert_eq!(status.settings["x3d_mode"].set.as_deref(), Some("cache"));
        // and the game's line does not claim that it was switched off
        assert_eq!(
            status.games[0].profile,
            "x3d_mode=cache, split-lock mitigation off (no effect here, not written), \
             performance profile"
        );

        // reload: the hardware is looked at again, and now the setting does something
        f.daemon.leave_alone(BTreeSet::new());
        f.tick_at(3);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(
            f.daemon.status().games[0].profile,
            "x3d_mode=cache, split-lock mitigation off, performance profile"
        );
        // and the other way round, while the game still runs: back to the value before
        f.daemon
            .leave_alone(BTreeSet::from([knobs::SPLIT_LOCK.to_string()]));
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "1", "performance"));
    }

    #[test]
    fn the_status_file_names_the_forced_settings_of_the_daemons_configuration() {
        let status_of = |f: &Fixture| -> (Status, String) {
            let text = fs::read_to_string(f.dir.path().join("status.json")).unwrap();
            (serde_json::from_str(&text).unwrap(), text)
        };
        let forcing = format!("force_settings = [\"disable_split_lock\"]\n{CONFIG}");
        let mut f = Fixture::new(&forcing);
        f.tick_at(0);
        let (status, _) = status_of(&f);
        assert_eq!(
            status.forced.iter().collect::<Vec<_>>(),
            ["disable_split_lock"]
        );

        // it is what the daemon runs with, so it follows a reload
        f.daemon.set_config(Config::parse(CONFIG).unwrap());
        f.tick_at(3);
        let (status, text) = status_of(&f);
        assert!(status.forced.is_empty());
        assert!(!text.contains("forced"), "{text}");
    }

    #[test]
    fn the_status_file_holds_only_what_the_daemon_knows_and_follows_a_new_profile() {
        let mut f = Fixture::new(CONFIG);
        let file = f.dir.path().join("status.json");
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("\"current\""), "{text}");
        let status: Status = serde_json::from_str(&text).unwrap();
        assert_eq!(status.settings["x3d_mode"].set.as_deref(), Some("cache"));
        assert_eq!(status.games[0].profile, f.daemon.status().games[0].profile);

        // same game, same processes, other profile: the file says so
        f.daemon.set_config(
            Config::parse(
                "min_uid = 0\n[games.\"wow.exe\"]\nname = \"WoW\"\nx3d_mode = \"frequency\"",
            )
            .unwrap(),
        );
        f.tick_at(3);
        let status: Status = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(status.games[0].name, "WoW (wow.exe)");
        assert!(status.games[0].profile.starts_with("x3d_mode=frequency"));
        // frequency is what the machine had anyway, so there is nothing to return to
        assert_eq!(
            status.settings["x3d_mode"].set.as_deref(),
            Some("frequency")
        );

        // a setting the machine lacks shows up as unavailable when the status is read
        fs::remove_file(f.dir.path().join("sys/split")).unwrap();
        let mut knobs = fake_knobs(f.dir.path(), true);
        let status = read_status(&file, knobs::read_all(&mut knobs)).unwrap();
        assert_eq!(status.settings["split_lock_mitigate"].current, None);
        assert_eq!(
            status.settings["x3d_mode"].current.as_deref(),
            Some("frequency")
        );
    }

    const SEVEN: [&str; 5] = ["/steam/reaper", "SteamLaunch", "AppId=7", "--", "seven"];

    #[test]
    fn shutdown_runs_no_stop_command_because_the_game_keeps_running() {
        let dir = TempDir::new("shutdown");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");
        f.daemon.shutdown();
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        let_commands_finish();
        assert!(
            !out.with_extension("stop").exists(),
            "the stop command ran although the game is still running"
        );
    }

    #[test]
    fn every_real_start_is_noted_once_and_a_takeover_is_none() {
        let mut f = Fixture::new(CONFIG);
        let seen = f.dir.path().join("seen.json");
        f.daemon.keep_seen(seen.clone());
        // a Steam game, the install scripts of another and an ignored one (228980 has
        // ignore = true in CONFIG)
        fake_proc(
            &f.proc(),
            500,
            &["/steam/reaper", "SteamLaunch", "AppId=1", "--", "game"],
        );
        fake_proc(
            &f.proc(),
            501,
            &[
                "/steam/reaper",
                "SteamLaunch",
                "AppId=2",
                "Install=1",
                "--",
                "x",
            ],
        );
        fake_proc(
            &f.proc(),
            502,
            &["/steam/reaper", "SteamLaunch", "AppId=228980", "--", "x"],
        );
        f.tick_at(0);
        let keys = |daemon: &Daemon| {
            daemon
                .seen()
                .iter()
                .map(|game| (game.key.clone(), game.starts))
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&f.daemon), [("1".to_string(), 1)]);
        assert_eq!(f.daemon.seen()[0].name, "Steam app 1");
        assert_eq!(f.daemon.seen()[0].by, crate::seen::By::Steam);
        // still running on the next look: no second start
        f.tick_at(3);
        assert_eq!(keys(&f.daemon), [("1".to_string(), 1)]);

        // a restart takes the game over: that is no start
        f.restart_at(5, CONFIG);
        f.daemon.keep_seen(seen.clone());
        f.tick_at(6);
        assert_eq!(f.daemon.active_keys(), ["1"]);
        assert_eq!(keys(&f.daemon), [("1".to_string(), 1)]);

        // the game ends and starts again: two starts, the same entry
        end_proc(&f.proc(), 500);
        f.tick_at(20);
        assert!(f.daemon.active_keys().is_empty());
        fake_proc(
            &f.proc(),
            503,
            &["/steam/reaper", "SteamLaunch", "AppId=1", "--", "game"],
        );
        f.tick_at(21);
        assert_eq!(keys(&f.daemon), [("1".to_string(), 2)]);
        let game = &f.daemon.seen()[0];
        assert!(game.last_seen >= game.first_seen);
        // and the file holds it for the next daemon
        assert_eq!(Seen::load(seen).games(), f.daemon.seen());
    }

    #[test]
    fn a_restarted_daemon_takes_over_a_running_game_without_its_start_command() {
        let dir = TempDir::new("restart");
        let out = dir.path().join("out");
        let config = counting_config(&out, "");
        let mut f = Fixture::new(&config);
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");
        let since = f.daemon.status().games[0].since;

        f.restart_at(10, &config);
        // between the two daemons everything is back …
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        f.tick_at(11);
        // … and the new one applies the profile again
        assert_eq!(f.daemon.active_keys(), ["7"]);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(f.daemon.status().games[0].since, since);
        let_commands_finish();
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start\n",
            "the start command ran again after a restart of the daemon"
        );
        assert!(!out.with_extension("stop").exists());

        // the game's real end, seen by the new daemon, runs the stop command once
        end_proc(&f.proc(), 700);
        f.tick_at(12);
        wait_for_text(&out.with_extension("stop"), "stop\n");
        assert!(!f.dir.path().join("games.json").exists());
    }

    /// `/proc/<pid>/stat` of a fake process that started `start` clock ticks after boot. The
    /// program name holds a space and a parenthesis, as real ones do.
    fn fake_stat(root: &Path, pid: u32, start: u64) {
        let stat = format!(
            "{pid} (Some Game) x) S 1 {pid} {pid} 0 -1 4194304 100 0 0 0 5 3 0 0 20 0 1 0 {start} 1000000 200 18446744073709551615\n"
        );
        fs::write(root.join(pid.to_string()).join("stat"), stat).unwrap();
    }

    #[test]
    fn another_process_with_the_pid_of_an_ended_game_does_not_hide_its_end() {
        let dir = TempDir::new("pidreuse");
        let out = dir.path().join("out");
        let config = counting_config(&out, "").replace("grace = 0", "grace = 5");
        let mut f = Fixture::new(&config);
        fake_proc(&f.proc(), 700, &SEVEN);
        fake_stat(&f.proc(), 700, 5_000);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");

        // while no daemon runs the game ends, and its pid goes to some other program
        f.daemon.shutdown();
        end_proc(&f.proc(), 700);
        fake_proc(&f.proc(), 700, &["/usr/bin/something-else"]);
        fake_stat(&f.proc(), 700, 90_000);
        f.daemon = start_daemon(f.dir.path(), &config, f.start + Duration::from_secs(600));
        f.tick_at(601);
        // not "still running but no game any more": the game is gone and ends the usual way
        assert_eq!(f.daemon.active_keys(), ["7"]);
        f.tick_at(606);
        assert!(f.daemon.active_keys().is_empty());
        wait_for_text(&out.with_extension("stop"), "stop\n");
    }

    /// A game whose commands record which run they belong to: pid and display of the game.
    fn run_config(out: &Path) -> String {
        format!(
            "grace = 5\nmin_uid = 0\n[games.7]\nstart = 'echo \"start $GAMECORE_PID $WAYLAND_DISPLAY\" >> {0}.start'\nstop = 'echo \"stop $GAMECORE_PID $WAYLAND_DISPLAY\" >> {0}.stop'\n",
            out.display()
        )
    }

    /// One run of game 7: its process with start time and session.
    fn fake_run(root: &Path, pid: u32, start: Option<u64>, display: &str) {
        fake_proc(root, pid, &SEVEN);
        if let Some(start) = start {
            fake_stat(root, pid, start);
        }
        fs::write(
            root.join(pid.to_string()).join("environ"),
            format!("WAYLAND_DISPLAY={display}\0"),
        )
        .unwrap();
    }

    #[test]
    fn a_game_restarted_while_no_daemon_ran_is_two_runs() {
        let dir = TempDir::new("tworuns");
        let out = dir.path().join("out");
        let config = run_config(&out);
        let mut f = Fixture::new(&config);
        fake_run(&f.proc(), 700, Some(5_000), "wayland-1");
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start 700 wayland-1\n");
        let first_since = f.daemon.status().games[0].since;

        // the service is stopped; the game ends and is started again before the service returns
        f.daemon.shutdown();
        end_proc(&f.proc(), 700);
        fake_run(&f.proc(), 800, Some(90_000), "wayland-2");
        std::thread::sleep(Duration::from_millis(1100));
        f.daemon = start_daemon(f.dir.path(), &config, f.start + Duration::from_secs(600));
        f.tick_at(601);

        assert_eq!(f.daemon.active_keys(), ["7"]);
        // the stop command of the first run, with what was saved of it …
        wait_for_text(&out.with_extension("stop"), "stop 700 wayland-1\n");
        // … and the start command of the second
        wait_for_text(
            &out.with_extension("start"),
            "start 700 wayland-1\nstart 800 wayland-2\n",
        );
        let game = &f.daemon.status().games[0];
        assert_eq!(game.pids, [800]);
        assert!(game.since > first_since, "the second run has its own start");
        assert_eq!(f.settings(), triple("cache", "0", "performance"));

        // from here on it is an ordinary game: one more stop when it ends
        end_proc(&f.proc(), 800);
        f.tick_at(610);
        wait_for_text(
            &out.with_extension("stop"),
            "stop 700 wayland-1\nstop 800 wayland-2\n",
        );
    }

    #[test]
    fn without_saved_start_times_a_game_found_again_counts_as_the_same_run() {
        // a games.json written before start times were recorded
        let dir = TempDir::new("oldfile");
        let out = dir.path().join("out");
        let config = run_config(&out);
        let mut f = Fixture::new(&config);
        fake_run(&f.proc(), 700, None, "wayland-1");
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start 700 wayland-1\n");

        f.daemon.shutdown();
        end_proc(&f.proc(), 700);
        fake_run(&f.proc(), 800, None, "wayland-2");
        f.daemon = start_daemon(f.dir.path(), &config, f.start + Duration::from_secs(600));
        f.tick_at(601);
        assert_eq!(f.daemon.active_keys(), ["7"]);
        assert_eq!(f.daemon.status().games[0].pids, [800]);
        let_commands_finish();
        assert!(!out.with_extension("stop").exists());
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start 700 wayland-1\n"
        );
    }

    #[test]
    fn a_game_that_restarts_itself_under_a_running_daemon_stays_one_run() {
        // the same change of processes, but seen by the daemon: the grace period bridges it
        let dir = TempDir::new("onerun");
        let out = dir.path().join("out");
        let config = run_config(&out);
        let mut f = Fixture::new(&config);
        fake_run(&f.proc(), 700, Some(5_000), "wayland-1");
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start 700 wayland-1\n");
        end_proc(&f.proc(), 700);
        f.tick_at(2);
        fake_run(&f.proc(), 800, Some(90_000), "wayland-1");
        // a reload in between must not turn it into two runs either
        f.daemon.set_config(Config::parse(&config).unwrap());
        f.tick_at(4);
        assert_eq!(f.daemon.status().games[0].pids, [800]);
        let_commands_finish();
        assert!(!out.with_extension("stop").exists());
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start 700 wayland-1\n"
        );
    }

    #[test]
    fn the_same_process_is_recognised_again_by_pid_and_start_time() {
        let dir = TempDir::new("sameproc");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(&f.proc(), 701, &["/opt/game/game.bin"]);
        fake_stat(&f.proc(), 701, 5_000);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");
        let saved = fs::read_to_string(f.dir.path().join("games.json")).unwrap();
        assert!(saved.contains("5000"), "{saved}");

        // the program is taken off the list while it keeps running: dropped, no stop command
        f.restart_at(600, "grace = 0\nmin_uid = 0");
        f.tick_at(601);
        assert!(f.daemon.active_keys().is_empty());
        f.tick_at(602);
        let_commands_finish();
        assert!(!out.with_extension("stop").exists());
    }

    /// The files in the runtime directory (the fixture keeps its fake /proc and /sys there too).
    fn runtime_files(f: &Fixture) -> Vec<String> {
        let mut files: Vec<String> = fs::read_dir(f.dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    }

    #[test]
    fn a_stopped_daemon_leaves_only_the_list_of_games_behind() {
        // The runtime directory outlives a stop of the service (RuntimeDirectoryPreserve=yes),
        // so whatever stays in it must still be true while no daemon runs.
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        assert_eq!(
            runtime_files(&f),
            ["games.json", "restore.json", "status.json"]
        );
        f.daemon.shutdown();
        assert_eq!(runtime_files(&f), ["games.json"]);

        // started again much later: the game is taken over, then ends, and nothing is left
        f.daemon = start_daemon(f.dir.path(), CONFIG, f.start + Duration::from_secs(7200));
        f.tick_at(7201);
        assert_eq!(f.daemon.active_keys(), ["7"]);
        end_proc(&f.proc(), 700);
        f.tick_at(7210);
        f.daemon.shutdown();
        assert!(runtime_files(&f).is_empty(), "{:?}", runtime_files(&f));
    }

    #[test]
    fn a_game_that_ended_while_the_daemon_was_away_gets_its_stop_command() {
        let dir = TempDir::new("away");
        let out = dir.path().join("out");
        let config = counting_config(&out, "").replace("grace = 0", "grace = 5");
        let mut f = Fixture::new(&config);
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");

        f.daemon.shutdown();
        end_proc(&f.proc(), 700);
        f.daemon = start_daemon(f.dir.path(), &config, f.start + Duration::from_secs(10));
        // the grace period counts from the takeover, as for any game that disappears
        f.tick_at(11);
        assert_eq!(f.daemon.active_keys(), ["7"]);
        f.tick_at(16);
        assert!(f.daemon.active_keys().is_empty());
        wait_for_text(&out.with_extension("stop"), "stop\n");
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start\n"
        );
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_game_the_new_configuration_ignores_is_not_taken_over() {
        let dir = TempDir::new("ignored");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");
        assert!(f.dir.path().join("games.json").exists());

        // on NixOS a changed configuration restarts the service
        f.restart_at(10, "grace = 0\nmin_uid = 0\n[games.7]\nignore = true");
        f.tick_at(11);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert!(!f.dir.path().join("games.json").exists());
        let_commands_finish();
        assert!(!out.with_extension("stop").exists());
    }

    #[test]
    fn the_saved_games_are_private_and_hold_only_the_session_variables() {
        use std::os::unix::fs::PermissionsExt;
        let mut f = Fixture::new("min_uid = 0");
        fake_proc(&f.proc(), 700, &SEVEN);
        fs::write(
            f.proc().join("700/environ"),
            "WAYLAND_DISPLAY=wayland-1\0API_TOKEN=do-not-keep\0LANG=de_DE.UTF-8\0",
        )
        .unwrap();
        f.tick_at(0);
        let path = f.dir.path().join("games.json");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("wayland-1") && text.contains("de_DE.UTF-8"));
        assert!(!text.contains("API_TOKEN"), "{text}");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "mode {mode:o}");
    }

    #[test]
    fn an_unreadable_games_file_is_ignored() {
        let mut f = Fixture::new("min_uid = 0");
        fs::write(f.dir.path().join("games.json"), "not json").unwrap();
        f.daemon = start_daemon(f.dir.path(), "min_uid = 0", f.start);
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["7"]);
    }

    const WINE: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        performance = false

        [[regex]]
        name = "launchers"
        pattern = '^(battle\.net|agent)\.exe$'
        priority = 10
        ignore = true

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        x3d_mode = "keep"

        [games."Wow.exe"]
        name = "World of Warcraft"
        performance = true
    "#;

    #[test]
    fn a_wine_game_found_by_a_regex_profile_gets_its_layers_and_says_why() {
        use crate::profile::Origin;

        let mut f = Fixture::new(WINE);
        fake_proc(&f.proc(), 501, &[r"C:\Battle.net\Battle.net.exe"]);
        fake_proc(&f.proc(), 502, &[r"C:\Hots\HeroesOfTheStorm_x64.exe"]);
        f.tick_at(0);
        // not listed anywhere: the regex profile alone makes it a game, the launcher is none
        assert_eq!(f.daemon.active_keys(), ["heroesofthestorm_x64.exe"]);
        // x3d_mode "keep" from the regex profile, performance off from [default], split lock built in
        assert_eq!(f.settings(), triple("frequency", "0", "balanced"));

        let wine = Origin::Regex {
            name: "wine".to_string(),
        };
        let status: Status =
            serde_json::from_str(&fs::read_to_string(f.dir.path().join("status.json")).unwrap())
                .unwrap();
        let why = &status.games[0].why;
        assert_eq!(why.layers, [Origin::General, wine.clone()]);
        assert_eq!(why.fields.x3d_mode, wine);
        assert_eq!(why.fields.power_profile, Origin::General);
        assert_eq!(why.fields.disable_split_lock, Origin::Builtin);

        // a second game with a profile of its own on top of the same regex profile
        fake_proc(&f.proc(), 503, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(3);
        assert_eq!(
            f.daemon.active_keys(),
            ["heroesofthestorm_x64.exe", "wow.exe"]
        );
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));
        let status = f.daemon.status();
        assert_eq!(status.games[1].name, "World of Warcraft (wow.exe)");
        assert_eq!(
            status.games[1].why.describe(),
            "[default] < regex \"wine\" < game \"wow.exe\""
        );

        end_proc(&f.proc(), 502);
        end_proc(&f.proc(), 503);
        f.tick_at(6);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    /// The regex profile named `rule` for every .exe, with the settings in `rule_settings`.
    fn wine_config(rule: &str, rule_settings: &str, extra: &str) -> String {
        format!(
            "grace = 0\nmin_uid = 0\n[default]\nperformance = false\n\
             [[regex]]\nname = \"{rule}\"\npattern = '\\.exe$'\n{rule_settings}\n{extra}"
        )
    }

    #[test]
    fn a_running_game_keeps_its_regex_profile_through_a_new_configuration() {
        let mut f = Fixture::new(&wine_config("wine", "x3d_mode = \"keep\"", ""));
        fake_proc(&f.proc(), 502, &[r"C:\Hots\HeroesOfTheStorm_x64.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("frequency", "0", "balanced"));

        // the regex profile changes: the running game follows it, it does not fall back to
        // [default] alone
        let changed = wine_config("wine", "x3d_mode = \"cache\"\nperformance = true", "");
        f.daemon.set_config(Config::parse(&changed).unwrap());
        f.tick_at(3);
        assert_eq!(f.daemon.active_keys(), ["heroesofthestorm_x64.exe"]);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        let status = f.daemon.status();
        assert_eq!(status.games[0].why.describe(), "[default] < regex \"wine\"");

        // another regex profile takes over, with a game profile on top: both are named
        let renamed = wine_config(
            "windows",
            "x3d_mode = \"keep\"",
            "[games.\"HeroesOfTheStorm_x64.exe\"]\nname = \"Heroes\"\ndisable_split_lock = false",
        );
        f.daemon.set_config(Config::parse(&renamed).unwrap());
        f.tick_at(6);
        assert_eq!(f.settings(), triple("frequency", "1", "balanced"));
        let status = f.daemon.status();
        assert_eq!(
            status.games[0].why.describe(),
            "[default] < regex \"windows\" < game \"heroesofthestorm_x64.exe\""
        );
        assert_eq!(status.games[0].name, "Heroes (heroesofthestorm_x64.exe)");

        // the regex profile now says "no game": dropped, the settings return
        let ignored = wine_config("wine", "ignore = true", "");
        f.daemon.set_config(Config::parse(&ignored).unwrap());
        f.tick_at(9);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_new_configuration_runs_no_command_for_a_game_found_by_a_regex_profile() {
        let dir = TempDir::new("regex-reload");
        let out = dir.path().join("log");
        let commands = format!(
            "start = 'echo start >> {0}'\nstop = 'echo stop >> {0}'",
            out.display()
        );
        let mut f = Fixture::new(&wine_config("wine", &commands, ""));
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        wait_for_text(&out, "start\n");

        let changed = wine_config("wine", &format!("{commands}\nx3d_mode = \"keep\""), "");
        f.daemon.set_config(Config::parse(&changed).unwrap());
        f.tick_at(3);
        assert_eq!(f.settings(), triple("frequency", "0", "balanced"));
        let_commands_finish();
        // the game was not ended and started again for its new profile
        assert_eq!(fs::read_to_string(&out).unwrap(), "start\n");

        end_proc(&f.proc(), 502);
        f.tick_at(6);
        wait_for_text(&out, "start\nstop\n");
    }

    #[test]
    fn the_stop_command_of_a_regex_profile_runs_for_a_game_that_is_gone_already() {
        for reload in [false, true] {
            let dir = TempDir::new("regex-stop");
            let out = dir.path().join("stopped");
            let config = format!(
                "poll_interval = 1\ngrace = 5\nmin_uid = 0\n[[regex]]\nname = \"wine\"\n\
                 pattern = '\\.exe$'\nstop = \"echo stop > {}\"\n",
                out.display()
            );
            let mut f = Fixture::new(&config);
            fake_proc(&f.proc(), 502, &[r"C:\Hots\HeroesOfTheStorm_x64.exe"]);
            f.tick_at(0);
            if reload {
                end_proc(&f.proc(), 502);
                f.tick_at(1);
                f.daemon.set_config(Config::parse(&config).unwrap());
            } else {
                f.daemon.shutdown();
                end_proc(&f.proc(), 502);
                f.daemon = start_daemon(f.dir.path(), &config, f.start + Duration::from_secs(1));
            }
            f.tick_at(2);
            f.tick_at(8);
            assert!(f.daemon.active_keys().is_empty());
            wait_for_text(&out, "stop\n");
        }
    }

    #[test]
    fn a_restarted_daemon_takes_over_a_game_with_its_regex_profile() {
        let config = wine_config(
            "wine",
            "x3d_mode = \"keep\"",
            "[games.\"wow.exe\"]\nperformance = true",
        );
        let mut f = Fixture::new(&config);
        fake_proc(&f.proc(), 502, &[r"C:\Hots\HeroesOfTheStorm_x64.exe"]);
        fake_proc(&f.proc(), 503, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));

        f.restart_at(3, &config);
        // taken over before the first scan, already with the regex profile in the profile
        let status = f.daemon.status();
        assert_eq!(status.games[0].why.describe(), "[default] < regex \"wine\"");
        assert_eq!(
            status.games[1].why.describe(),
            "[default] < regex \"wine\" < game \"wow.exe\""
        );
        f.tick_at(3);
        assert_eq!(
            f.daemon.active_keys(),
            ["heroesofthestorm_x64.exe", "wow.exe"]
        );
        // x3d_mode "keep" from the regex profile: without it the built-in "cache" would apply
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));
    }

    /// Feral GameMode on the fake system: its daemon process, the number of games registered
    /// with it, and the settings it writes while one is (governor/power profile and split
    /// lock; the X3D mode is none of its business).
    const GAMEMODED: u32 = 900;

    /// `gamemoded` comes up the way it does on a real machine: on the first request, and with
    /// no game registered yet.
    fn gamemode_daemon_starts(f: &Fixture) {
        fake_proc(&f.proc(), GAMEMODED, &["/usr/bin/gamemoded", "-d"]);
        gamemode_has_clients(f, 0);
    }

    fn gamemode_daemon_stops(f: &Fixture) {
        end_proc(&f.proc(), GAMEMODED);
        let _ = fs::remove_file(f.dir.path().join("gamemode-clients"));
    }

    /// `count` games are registered with GameMode from now on.
    fn gamemode_has_clients(f: &Fixture, count: u32) {
        fs::write(f.dir.path().join("gamemode-clients"), count.to_string()).unwrap();
    }

    /// GameMode stops answering (no session bus, a daemon that hangs).
    fn gamemode_stops_answering(f: &Fixture) {
        fs::remove_file(f.dir.path().join("gamemode-clients")).unwrap();
    }

    /// How often GameMode has been asked for its clients so far.
    fn times_asked(f: &Fixture) -> usize {
        fs::read_to_string(f.dir.path().join("gamemode-asked"))
            .map_or(0, |text| text.lines().count())
    }

    /// Someone other than GameCore writes a setting of the fake system.
    fn write_setting(f: &Fixture, name: &str, value: &str) {
        fs::write(f.dir.path().join("sys").join(name), value).unwrap();
    }

    fn status_file(f: &Fixture) -> Status {
        serde_json::from_str(&fs::read_to_string(f.dir.path().join("status.json")).unwrap())
            .unwrap()
    }

    #[test]
    fn a_gamemode_daemon_without_a_registered_game_does_not_keep_gamecore_from_its_work() {
        // gamemoded stays after its last game, until the session ends: that alone is no use
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        f.tick_at(0);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(3);
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(status_file(&f).gamemode, None);
        end_proc(&f.proc(), 502);
        f.tick_at(20);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_game_registering_with_gamemode_while_a_game_runs_takes_the_settings_back() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert!(f.dir.path().join("restore.json").exists());

        // a second game is started through GameMode: its daemon comes up, the game registers,
        // and GameMode writes its own value for the power setting before GameCore's next scan
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        write_setting(&f, "power", "gamemode-governor");
        f.tick_at(3);
        // GameCore's own values are back, the one GameMode wrote is left to GameMode
        assert_eq!(f.settings(), triple("frequency", "1", "gamemode-governor"));
        // and nothing is remembered: there is nothing GameCore would ever write back
        assert!(!f.dir.path().join("restore.json").exists());
        let status = status_file(&f);
        assert_eq!(status.gamemode.unwrap().clients, Some(1));
        assert_eq!(status.games[0].key, "wow.exe");
        for setting in status.settings.values() {
            assert_eq!((&setting.set, &setting.restore), (&None, &None));
        }

        // nothing is enforced while GameMode is in use, whatever it does to the settings
        write_setting(&f, "split", "0");
        f.tick_at(6);
        f.tick_at(9);
        assert_eq!(f.settings(), triple("frequency", "0", "gamemode-governor"));

        // GameCore's game ends, later GameMode's: GameMode puts its values back and GameCore
        // adds nothing of its own
        end_proc(&f.proc(), 502);
        f.tick_at(20);
        assert!(f.daemon.active_keys().is_empty());
        write_setting(&f, "split", "1");
        write_setting(&f, "power", "balanced");
        gamemode_has_clients(&f, 0);
        f.tick_at(23);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert_eq!(status_file(&f).gamemode, None);
        f.daemon.shutdown();
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn the_last_game_leaving_gamemode_applies_the_profile_from_the_values_found_then() {
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 2);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.daemon.active_keys(), ["wow.exe"]);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));

        // one of GameMode's games ends: still in use
        gamemode_has_clients(&f, 1);
        // meanwhile the user picks another power profile on the desktop
        write_setting(&f, "power", "power-saver");
        f.tick_at(3);
        assert_eq!(f.settings(), triple("frequency", "1", "power-saver"));
        assert_eq!(status_file(&f).gamemode.unwrap().clients, Some(1));

        // the other one ends too; gamemoded itself stays, as it does
        gamemode_has_clients(&f, 0);
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        let status = status_file(&f);
        assert_eq!(status.gamemode, None);
        // what will return is what was there when GameCore took over, not an older snapshot
        assert_eq!(
            status.settings["power_profile"].restore.as_deref(),
            Some("power-saver")
        );
        assert_eq!(
            status.settings["x3d_mode"].restore.as_deref(),
            Some("frequency")
        );

        end_proc(&f.proc(), 502);
        f.tick_at(20);
        assert_eq!(f.settings(), triple("frequency", "1", "power-saver"));
    }

    #[test]
    fn a_gamemode_daemon_stopped_while_in_use_ends_the_use_as_well() {
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        let asked = times_asked(&f);

        gamemode_daemon_stops(&f);
        f.tick_at(3);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(status_file(&f).gamemode, None);
        // nobody is asked when there is no gamemoded: the question would start one
        assert_eq!(times_asked(&f), asked);
    }

    #[test]
    fn gamemode_in_use_when_the_daemon_starts_keeps_it_from_changing_anything() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));

        // a game registers with GameMode, the service is restarted: the new daemon finds both
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.restart_at(10, CONFIG);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        f.tick_at(11);
        f.tick_at(14);
        // the game is taken over, but its profile is not applied
        assert_eq!(f.daemon.active_keys(), ["wow.exe"]);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert!(!f.dir.path().join("restore.json").exists());
        assert!(status_file(&f).gamemode.is_some());

        // a daemon started with GameMode in use and no game of its own behaves the same once
        // a game starts
        end_proc(&f.proc(), 502);
        f.tick_at(30);
        f.restart_at(40, CONFIG);
        f.tick_at(41);
        fake_proc(&f.proc(), 503, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(44);
        assert_eq!(f.daemon.active_keys(), ["wow.exe"]);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_game_started_while_gamemode_is_active_does_not_leave_gamemodes_values_behind() {
        // F10: GameMode is active when a game starts. Its values must never become the ones
        // GameCore returns to.
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        write_setting(&f, "split", "0");
        write_setting(&f, "power", "performance");
        f.tick_at(0);

        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(3);
        f.tick_at(6);
        // GameMode's values, untouched; the X3D mode is not GameMode's and stays as well
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));

        // GameMode's own game ends: it puts back what it found
        write_setting(&f, "split", "1");
        write_setting(&f, "power", "balanced");
        gamemode_has_clients(&f, 0);
        f.tick_at(9);
        // GameCore takes over the game that still runs, from the values of before GameMode
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(
            f.daemon.status().settings["split_lock_mitigate"]
                .restore
                .as_deref(),
            Some("1")
        );

        end_proc(&f.proc(), 502);
        f.tick_at(20);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn gamemode_in_use_for_the_whole_game_leaves_every_value_to_gamemode() {
        // F10 with the game itself started through GameMode: both end together
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        write_setting(&f, "split", "0");
        write_setting(&f, "power", "performance");
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        f.tick_at(3);
        assert_eq!(f.settings(), triple("frequency", "0", "performance"));
        // the game ends, GameMode restores; GameCore still counts the game for its grace period
        end_proc(&f.proc(), 502);
        write_setting(&f, "split", "1");
        write_setting(&f, "power", "balanced");
        gamemode_has_clients(&f, 0);
        f.tick_at(4);
        assert_eq!(f.daemon.active_keys(), ["wow.exe"]);
        f.tick_at(20);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn a_value_gamemode_writes_back_after_taking_gamecores_for_the_original_is_put_right() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));

        // A game registers with GameMode. GameMode finds the split lock at 0, takes that for
        // the original value and has nothing to write. Then GameCore's scan steps aside.
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(3);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));

        // GameMode's game leaves: GameMode writes back what it took for the original value
        write_setting(&f, "split", "0");
        gamemode_has_clients(&f, 0);
        f.tick_at(6);
        // GameCore's game still runs and wants exactly that; but what returns afterwards is
        // the value from before GameCore, not the one GameMode wrote
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(
            status_file(&f).settings["split_lock_mitigate"]
                .restore
                .as_deref(),
            Some("1")
        );
        end_proc(&f.proc(), 502);
        f.tick_at(20);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert!(!f.dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_value_gamemode_writes_back_when_no_game_is_left_returns_to_the_original() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(3);
        // GameCore's game ends first
        end_proc(&f.proc(), 502);
        f.tick_at(10);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));

        // much later GameMode's game leaves, and GameMode writes GameCore's old value
        write_setting(&f, "split", "0");
        gamemode_has_clients(&f, 0);
        f.tick_at(3600);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        assert_eq!(f.daemon.status().settings["split_lock_mitigate"].set, None);
    }

    #[test]
    fn a_late_write_of_gamemode_is_put_right_for_a_while_and_then_left_alone() {
        let mut f = Fixture::new(CONFIG);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(3);
        end_proc(&f.proc(), 502);
        f.tick_at(10);

        // GameMode reports no game a moment before its helper has written the value
        gamemode_has_clients(&f, 0);
        f.tick_at(13);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        write_setting(&f, "split", "0");
        f.tick_at(16);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));

        // long after GameMode is done the same value is somebody's choice: left alone
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(100);
        gamemode_has_clients(&f, 1);
        f.tick_at(103);
        end_proc(&f.proc(), 502);
        gamemode_has_clients(&f, 0);
        f.tick_at(110);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        f.tick_at(113);
        write_setting(&f, "split", "0");
        f.tick_at(200);
        f.tick_at(203);
        assert_eq!(f.settings(), triple("frequency", "0", "balanced"));
    }

    #[test]
    fn a_gamemode_daemon_that_cannot_be_asked_counts_as_in_use() {
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_stops_answering(&f);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        f.tick_at(3);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        let gamemode = status_file(&f).gamemode.expect("GameMode in the status");
        assert_eq!(gamemode.clients, None);
        assert_eq!(gamemode.pids, [GAMEMODED]);

        // once it answers, the answer counts
        gamemode_has_clients(&f, 0);
        f.tick_at(6);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        assert_eq!(status_file(&f).gamemode, None);

        // and an answer that stops coming while a game runs takes the settings back
        gamemode_stops_answering(&f);
        f.tick_at(9);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn gamemode_is_asked_only_while_the_answer_matters() {
        let mut f = Fixture::new(CONFIG);
        // no gamemoded: nobody to ask, with or without a game
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        end_proc(&f.proc(), 502);
        f.tick_at(10);
        assert_eq!(times_asked(&f), 0);

        // gamemoded, but no game GameCore would change anything for: not asked either
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        for seconds in 11..15 {
            f.tick_at(seconds);
        }
        assert_eq!(times_asked(&f), 0);
        assert_eq!(f.daemon.status().gamemode, None);
        // a game whose profile changes no setting is no reason to ask
        fake_proc(
            &f.proc(),
            600,
            &["/steam/reaper", "SteamLaunch", "AppId=427520"],
        );
        write_setting(&f, "x3d", "cache");
        f.daemon.set_config(
            Config::parse("min_uid = 0\n[default]\nx3d_mode = \"keep\"\ndisable_split_lock = false\nperformance = false").unwrap(),
        );
        f.tick_at(15);
        assert_eq!(f.daemon.active_keys(), ["427520"]);
        assert_eq!(times_asked(&f), 0);
        end_proc(&f.proc(), 600);
        f.daemon.set_config(Config::parse(CONFIG).unwrap());
        write_setting(&f, "x3d", "frequency");
        f.tick_at(30);

        // a game with settings: asked once per scan
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(31);
        f.tick_at(34);
        assert_eq!(times_asked(&f), 2);
        assert!(f.daemon.status().gamemode.is_some());

        // GameCore's game ends while GameMode is in use: it is asked on, until the use ends
        end_proc(&f.proc(), 502);
        f.tick_at(50);
        f.tick_at(53);
        assert!(f.daemon.active_keys().is_empty());
        assert_eq!(times_asked(&f), 4);
        assert!(f.daemon.status().gamemode.is_some());
        gamemode_has_clients(&f, 0);
        f.tick_at(56);
        assert_eq!(times_asked(&f), 5);
        assert_eq!(f.daemon.status().gamemode, None);
        // ... and then no more
        f.tick_at(59);
        f.tick_at(62);
        assert_eq!(times_asked(&f), 5);
    }

    #[test]
    fn gamemode_coming_into_use_is_reported_once_not_on_every_scan() {
        let mut f = Fixture::new(CONFIG);
        let daemon = vec![(1000, 900)];
        assert_eq!(f.daemon.note_gamemode(Vec::new(), Some(0)), None);
        // a daemon without a game is nothing to report
        assert_eq!(f.daemon.note_gamemode(daemon.clone(), Some(0)), None);
        assert_eq!(
            f.daemon.note_gamemode(daemon.clone(), Some(1)),
            Some(GameModeChange::Started)
        );
        for _ in 0..5 {
            assert_eq!(f.daemon.note_gamemode(daemon.clone(), Some(1)), None);
        }
        // more games, no answer for once, a second user's daemon: still the same state
        assert_eq!(f.daemon.note_gamemode(daemon.clone(), Some(3)), None);
        assert_eq!(f.daemon.note_gamemode(daemon.clone(), None), None);
        assert_eq!(
            f.daemon
                .note_gamemode(vec![(1000, 900), (1001, 950)], Some(2)),
            None
        );
        let status = f.daemon.status().gamemode.unwrap();
        assert_eq!((status.pids, status.clients), (vec![900, 950], Some(2)));
        assert_eq!(
            f.daemon.note_gamemode(daemon.clone(), Some(0)),
            Some(GameModeChange::Ended)
        );
        assert_eq!(f.daemon.note_gamemode(daemon.clone(), Some(0)), None);
        // the next time it comes into use is a new change and is said again
        assert_eq!(
            f.daemon.note_gamemode(daemon.clone(), None),
            Some(GameModeChange::Started)
        );
        // the daemon gone is the end of it, whatever was known before
        assert_eq!(
            f.daemon.note_gamemode(Vec::new(), Some(0)),
            Some(GameModeChange::Ended)
        );

        // and through the scans: the state holds over any number of them
        let mut f = Fixture::new(CONFIG);
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(0);
        let first = status_file(&f).gamemode.unwrap();
        for seconds in 1..10 {
            f.tick_at(seconds);
        }
        assert_eq!(status_file(&f).gamemode.unwrap(), first);
    }

    #[test]
    fn the_status_file_says_that_gamemode_is_in_use_and_what_to_do() {
        let mut f = Fixture::new(CONFIG);
        f.tick_at(0);
        let text = fs::read_to_string(f.dir.path().join("status.json")).unwrap();
        assert!(text.contains("\"gamemode\": null"), "{text}");

        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        fake_proc(&f.proc(), 502, &[r"C:\WoW\Wow.exe"]);
        f.tick_at(3);
        let gamemode = status_file(&f).gamemode.expect("GameMode in the status");
        assert_eq!(gamemode.pids, [GAMEMODED]);
        assert_eq!(gamemode.clients, Some(1));
        assert_eq!(gamemode.users.len(), 1);
        assert!(gamemode.since > 0);
        assert!(gamemode.message.contains("changes no setting"));
        let advice = gamemode.advice.join("\n");
        for needed in [
            "gamemoderun",
            "Enable Feral GameMode",
            "LD_PRELOAD",
            "systemctl --user stop gamemoded.service",
        ] {
            assert!(advice.contains(needed), "{needed} is missing in:\n{advice}");
        }

        gamemode_has_clients(&f, 0);
        f.tick_at(6);
        assert_eq!(status_file(&f).gamemode, None);

        // a status file from before these fields existed still reads
        let old: Status = serde_json::from_str(r#"{"games":[],"settings":{}}"#).unwrap();
        assert_eq!(old.gamemode, None);
        let older = r#"{"games":[],"settings":{},"gamemode":{"users":["a"],"pids":[1],"since":1,"message":"m","advice":[]}}"#;
        let old: Status = serde_json::from_str(older).unwrap();
        assert_eq!(old.gamemode.unwrap().clients, None);
    }

    #[test]
    fn start_and_stop_commands_run_while_gamemode_is_in_use() {
        // "changes no setting" is about the settings; the commands are the user's own
        let dir = TempDir::new("gamemode-commands");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(0);
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(1);
        wait_for_text(&out.with_extension("start"), "start\n");
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        end_proc(&f.proc(), 700);
        f.tick_at(2);
        wait_for_text(&out.with_extension("stop"), "stop\n");
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
    }

    #[test]
    fn gamemode_coming_and_going_runs_no_start_or_stop_command() {
        let dir = TempDir::new("gamemode-toggle");
        let out = dir.path().join("out");
        let mut f = Fixture::new(&counting_config(&out, ""));
        fake_proc(&f.proc(), 700, &SEVEN);
        f.tick_at(0);
        wait_for_text(&out.with_extension("start"), "start\n");
        gamemode_daemon_starts(&f);
        gamemode_has_clients(&f, 1);
        f.tick_at(1);
        assert_eq!(f.settings(), triple(IDLE.0, IDLE.1, IDLE.2));
        gamemode_has_clients(&f, 0);
        f.tick_at(2);
        assert_eq!(f.daemon.active_keys(), ["7"]);
        assert_eq!(f.settings(), triple("cache", "0", "performance"));
        let_commands_finish();
        assert_eq!(
            fs::read_to_string(out.with_extension("start")).unwrap(),
            "start\n"
        );
        assert!(!out.with_extension("stop").exists());
    }

    #[test]
    fn gamemode_is_asked_on_the_users_session_bus_without_starting_its_daemon() {
        let args = |command: &Command| -> Vec<String> {
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        let env = |command: &Command, name: &str| -> Option<String> {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
        };
        let ask = [
            "--user",
            "--auto-start=no",
            "--timeout=2",
            "call",
            "com.feralinteractive.GameMode",
            "/com/feralinteractive/GameMode",
            "org.freedesktop.DBus.Properties",
            "Get",
            "ss",
            "com.feralinteractive.GameMode",
            "ClientCount",
        ];
        // as the user themselves (a dry run, say), with or without systemd
        for systemd in [true, false] {
            let own = gamemode_query(1000, 1000, systemd).unwrap();
            assert_eq!(own.get_program(), "busctl");
            assert_eq!(args(&own), ask);
            assert_eq!(
                env(&own, "DBUS_SESSION_BUS_ADDRESS").as_deref(),
                Some("unix:path=/run/user/1000/bus")
            );
            assert_eq!(
                env(&own, "XDG_RUNTIME_DIR").as_deref(),
                Some("/run/user/1000")
            );
            // another user's bus is out of reach for anyone but root
            assert!(gamemode_query(1001, 1000, systemd).is_none());
        }

        // root under systemd leaves the change of user to systemd
        let root = gamemode_query(1000, 0, true).unwrap();
        assert_eq!(root.get_program(), "systemd-run");
        let mut expected = vec![
            "--quiet",
            "--collect",
            "--wait",
            "--pipe",
            "--uid=1000",
            "--property=LogLevelMax=warning",
            "--property=RuntimeMaxSec=5",
            "--description=GameCore asks whether GameMode is in use",
            "--setenv=XDG_RUNTIME_DIR=/run/user/1000",
            "--setenv=DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus",
            "--",
            "busctl",
        ];
        expected.extend(ask);
        assert_eq!(args(&root), expected);
        // root without systemd asks as the user; one that does not exist cannot be asked
        assert!(gamemode_query(u32::MAX - 7, 0, false).is_none());
        // root asking about root's own gamemoded needs no change of user
        assert_eq!(gamemode_query(0, 0, true).unwrap().get_program(), "busctl");

        assert_eq!(parse_client_count("v i 0\n"), Some(0));
        assert_eq!(parse_client_count("v i 12\n"), Some(12));
        assert_eq!(parse_client_count("i 1\n"), None);
        assert_eq!(parse_client_count("v i -1\n"), None);
        assert_eq!(parse_client_count(""), None);
    }

    fn wait_for(path: &Path) -> String {
        for _ in 0..100 {
            if let Ok(text) = fs::read_to_string(path) {
                if text.ends_with('\n') {
                    return text;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{} was not written", path.display());
    }

    /// Wait until the file holds exactly this text (commands run on their own and take a moment).
    fn wait_for_text(path: &Path, expected: &str) {
        for _ in 0..100 {
            if fs::read_to_string(path).is_ok_and(|text| text == expected) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "{}: expected {expected:?}, found {:?}",
            path.display(),
            fs::read_to_string(path).ok()
        );
    }

    #[test]
    fn start_and_stop_commands_run_with_the_game_in_their_environment() {
        let dir = TempDir::new("script");
        let out = dir.path().join("out");
        let config = format!(
            "grace = 0\nmin_uid = 0\n[games.7]\nname = \"Seven\"\nstart = 'echo \"$GAMECORE_EVENT $GAMECORE_GAME $GAMECORE_PID\" > {0}.start'\nstop = 'echo \"$GAMECORE_EVENT $GAMECORE_NAME\" > {0}.stop'\n",
            out.display()
        );
        let mut f = Fixture::new(&config);
        fake_proc(
            &f.proc(),
            700,
            &["/steam/reaper", "SteamLaunch", "AppId=7", "--", "seven"],
        );
        f.tick_at(0);
        assert_eq!(wait_for(&out.with_extension("start")), "start 7 700\n");
        end_proc(&f.proc(), 700);
        f.tick_at(1);
        assert_eq!(
            wait_for(&out.with_extension("stop")),
            "stop Seven (Steam 7)\n"
        );
    }

    #[test]
    fn the_threads_of_each_game_get_their_own_priority_and_cores_and_go_back() {
        use crate::tasks::{Memory, IO_PRIORITY, NICE, PIN_CORES};
        let config = r#"
            grace = 0
            min_uid = 0
            [default]
            x3d_mode = "keep"
            disable_split_lock = false
            power_profile = "keep"
            io_priority = "best-effort/0"
            [games."a.exe"]
            nice = -5
            pin_cores = "0-3"
            [games."b.exe"]
            nice = -10
            pin_cores = "cache"
        "#;
        let mut f = Fixture::new(config);
        let memory = Memory::default();
        let proc = f.proc();
        let tasks = |memory: &Memory| {
            let mut tasks =
                Tasks::with_threads(proc.clone(), Box::new(memory.clone()), None, false);
            tasks.set_cores(CoreSets {
                cache: Err("every L3 cache of this processor has the same size".to_string()),
                performance: Err("no hybrid".to_string()),
                online: Some("0-31".parse().unwrap()),
            });
            tasks
        };
        f.daemon.set_tasks(tasks(&memory));
        fake_proc(&f.proc(), 10, &["C:\\a.exe"]);
        f.tick_at(1);
        assert_eq!(memory.get(NICE, 10), "-5");
        assert_eq!(memory.get(PIN_CORES, 10), "0-3");
        assert_eq!(memory.get(IO_PRIORITY, 10), "best-effort/0");
        // the second game: its own values, and its cores are not on this machine
        fake_proc(&f.proc(), 11, &["C:\\b.exe"]);
        f.tick_at(2);
        assert_eq!(memory.get(NICE, 11), "-10");
        assert_eq!(memory.get(PIN_CORES, 11), "0-31");
        assert_eq!(memory.get(NICE, 10), "-5");
        let status = f.daemon.status();
        let b = status
            .games
            .iter()
            .find(|game| game.key == "b.exe")
            .unwrap();
        assert_eq!(b.settings[NICE].set.as_deref(), Some("-10"));
        assert_eq!(b.settings[NICE].restore, ["0"]);
        assert_eq!(
            b.settings[PIN_CORES].skipped.as_ref().unwrap().value,
            "cache"
        );
        assert!(
            b.profile.contains(
                "pinned to the cores with the larger L3 cache (not set here: every L3 cache"
            ),
            "{}",
            b.profile
        );
        // what the status file says, too
        let text = fs::read_to_string(f.dir.path().join("status.json")).unwrap();
        assert!(text.contains("\"nice\""), "{text}");

        // a new configuration without nice for a.exe: it goes back, the rest stays
        let changed = config.replace("nice = -5\n", "");
        f.daemon.set_config(Config::parse(&changed).unwrap());
        f.tick_at(3);
        assert_eq!(memory.get(NICE, 10), "0");
        assert_eq!(memory.get(PIN_CORES, 10), "0-3");

        // GameMode in use: nothing of it stays
        fs::write(f.dir.path().join("gamemode-clients"), "1").unwrap();
        fake_proc(&f.proc(), 50, &["gamemoded"]);
        f.tick_at(4);
        assert_eq!(memory.get(PIN_CORES, 10), "0-31");
        assert_eq!(memory.get(NICE, 11), "0");
        fs::write(f.dir.path().join("gamemode-clients"), "0").unwrap();
        f.tick_at(5);
        assert_eq!(memory.get(NICE, 11), "-10");

        // the daemon stops: everything goes back; the next one sets it again
        f.daemon.shutdown();
        assert_eq!(memory.get(NICE, 11), "0");
        assert_eq!(memory.get(IO_PRIORITY, 10), "none");
        f.restart_at(6, &changed);
        f.daemon.set_tasks(tasks(&memory));
        f.tick_at(6);
        assert_eq!(memory.get(NICE, 11), "-10");
        assert_eq!(memory.get(PIN_CORES, 10), "0-3");

        // a game that ends takes its values with it
        crate::testutil::end_proc(&f.proc(), 10);
        f.tick_at(7);
        assert!(f
            .daemon
            .status()
            .games
            .iter()
            .all(|game| game.key != "a.exe"));
    }

    #[test]
    fn the_unit_of_a_game_gets_its_cpu_weight_and_its_own_back() {
        use crate::weight::{Memory, Weights, NOT_SET};
        let config = "grace = 0\nmin_uid = 0\n[default]\nx3d_mode = \"keep\"\n\
                      disable_split_lock = false\npower_profile = \"keep\"\n\
                      [games.\"a.exe\"]\ncpu_weight = 1000\n";
        let mut f = Fixture::new(config);
        let memory = Memory::default();
        let weights = |memory: &Memory, f: &Fixture| {
            Weights::with_systemd(
                f.proc(),
                f.dir.path().join("cgroup"),
                Box::new(memory.clone()),
                Some(f.dir.path().join("weights.json")),
                false,
            )
        };
        f.daemon.set_weights(weights(&memory, &f));
        fake_proc(&f.proc(), 10, &["C:\\a.exe"]);
        fs::write(
            f.proc().join("10/cgroup"),
            "0::/system.slice/gc-a.service\n",
        )
        .unwrap();
        let unit = f.dir.path().join("cgroup/system.slice/gc-a.service");
        fs::create_dir_all(&unit).unwrap();
        f.tick_at(1);
        assert_eq!(memory.get("gc-a.service"), "1000");
        let status = f.daemon.status();
        let weight = &status.games[0].settings[CPU_WEIGHT];
        assert_eq!(weight.set.as_deref(), Some("1000"));
        assert_eq!(weight.unit.as_deref(), Some("gc-a.service"));
        assert!(status.games[0].profile.contains("CPU weight 1000"));
        // a restart puts it back and sets it again; the state file holds it meanwhile
        f.restart_at(2, config);
        assert_eq!(memory.get("gc-a.service"), NOT_SET);
        f.daemon.set_weights(weights(&memory, &f));
        f.tick_at(2);
        assert_eq!(memory.get("gc-a.service"), "1000");
        assert!(f.dir.path().join("weights.json").exists());
        // the game ends
        crate::testutil::end_proc(&f.proc(), 10);
        f.tick_at(3);
        assert_eq!(memory.get("gc-a.service"), NOT_SET);
        assert!(!f.dir.path().join("weights.json").exists());

        // A game whose unit goes with it (a scope of its own): during the grace time after its
        // last process, and when it is over, there is nothing to say and nothing to put back
        let graced = config.replace("grace = 0", "grace = 5");
        f.restart_at(10, &graced);
        f.daemon.set_weights(weights(&memory, &f));
        fake_proc(&f.proc(), 11, &["C:\\a.exe"]);
        fs::write(
            f.proc().join("11/cgroup"),
            "0::/system.slice/gc-a.service\n",
        )
        .unwrap();
        f.tick_at(10);
        assert_eq!(memory.get("gc-a.service"), "1000");
        crate::testutil::end_proc(&f.proc(), 11);
        fs::remove_dir_all(&unit).unwrap();
        f.tick_at(11);
        // still the game for a while: it keeps its unit, and no wish is passed over
        let status = f.daemon.status();
        let weight = &status.games[0].settings[CPU_WEIGHT];
        assert_eq!(weight.skipped, None, "{weight:?}");
        assert_eq!(weight.unit.as_deref(), Some("gc-a.service"));
        f.tick_at(20);
        assert!(f.daemon.status().games.is_empty());
        // the unit is gone: nothing was asked of systemd, the state file is empty
        assert_eq!(
            memory.get("gc-a.service"),
            "1000",
            "no write to a unit that is gone"
        );
        assert!(!f.dir.path().join("weights.json").exists());
    }

    /// A scheduler named in [default], a game that sets nice, the X3D mode and the I/O priority
    /// itself, and one that keeps the scheduler and sets nice and the other X3D mode.
    const SCX_GAMES: &str = "grace = 0\nmin_uid = 0\n[default]\nx3d_mode = \"keep\"\n\
                             disable_split_lock = false\npower_profile = \"keep\"\n\
                             scx_scheduler = \"scx_lavd\"\n\
                             [games.\"a.exe\"]\nnice = -5\nx3d_mode = \"cache\"\n\
                             io_priority = \"best-effort/0\"\n\
                             [games.\"b.exe\"]\nscx_scheduler = \"keep\"\nnice = -3\n\
                             x3d_mode = \"frequency\"\n";

    /// The kernel runs `ops` as its sched_ext scheduler (`/sys/kernel/sched_ext`), or none.
    fn kernel_runs(f: &Fixture, ops: Option<&str>) {
        let dir = f.dir.path().join("sys/kernel/sched_ext");
        fs::create_dir_all(dir.join("root")).unwrap();
        fs::write(
            dir.join("state"),
            if ops.is_some() {
                "enabled\n"
            } else {
                "disabled\n"
            },
        )
        .unwrap();
        fs::write(dir.join("root/ops"), ops.unwrap_or_default()).unwrap();
    }

    #[test]
    fn what_a_sched_ext_scheduler_decides_itself_is_not_written_and_said() {
        use crate::tasks::{Memory, IO_PRIORITY, NICE};
        let mut f = Fixture::new(SCX_GAMES);
        let memory = Memory::default();
        f.daemon.set_tasks(Tasks::with_threads(
            f.proc(),
            Box::new(memory.clone()),
            None,
            false,
        ));
        let file = f.dir.path().join("sys/x3d");
        let x3d = move || fs::read_to_string(&file).unwrap();
        fake_proc(&f.proc(), 10, &["/games/a.exe"]);
        f.tick_at(1);
        // the scheduler is to run; nice is its business, the I/O priority is not, and the X3D
        // mode is set with it - before it, as no scheduler runs yet
        let wanted = f.daemon.wanted();
        assert_eq!(
            wanted.get(knobs::SCHED_EXT).map(String::as_str),
            Some("scx_lavd/auto")
        );
        assert_eq!(x3d(), "cache");
        assert_eq!(memory.get(NICE, 10), "0");
        assert_eq!(memory.get(IO_PRIORITY, 10), "best-effort/0");
        let status = f.daemon.status();
        let game = &status.games[0];
        let skipped = game.settings[NICE].skipped.as_ref().unwrap();
        assert_eq!(skipped.value, "-5");
        assert!(
            skipped
                .reason
                .starts_with("not with scx_lavd: it decides this itself (it reads the nice"),
            "{}",
            skipped.reason
        );
        assert!(!game.settings.contains_key(knobs::X3D_MODE));
        assert!(
            game.profile
                .contains("nice -5 (not applied: not with scx_lavd: it decides"),
            "{}",
            game.profile
        );
        // the scheduler runs now; a game that keeps the scheduler runs under the same one:
        // its nice waits as well, and its X3D mode is not switched under the scheduler
        kernel_runs(&f, Some("lavd"));
        fake_proc(&f.proc(), 20, &["/games/b.exe"]);
        f.tick_at(2);
        assert_eq!(memory.get(NICE, 20), "0");
        assert_eq!(x3d(), "cache");
        let status = f.daemon.status();
        let b = status
            .games
            .iter()
            .find(|game| game.key == "b.exe")
            .unwrap();
        assert!(b.settings[NICE]
            .skipped
            .as_ref()
            .unwrap()
            .reason
            .starts_with("not with scx_lavd"));
        let mode = b.settings[knobs::X3D_MODE].skipped.as_ref().unwrap();
        assert_eq!(mode.value, "frequency");
        assert!(
            mode.reason
                .starts_with("not while scx_lavd runs: the X3D mode is set before"),
            "{}",
            mode.reason
        );
        // the game with the scheduler ends: the scheduler goes back first, the X3D mode stays
        // while the kernel still runs it - and it runs on, not started by GameCore any more
        fs::remove_dir_all(f.proc().join("10")).unwrap();
        f.tick_at(3);
        assert_eq!(f.daemon.wanted().get(knobs::SCHED_EXT), None);
        assert_eq!(x3d(), "cache");
        let status = f.daemon.status();
        let reason = &status.games[0].settings[NICE]
            .skipped
            .as_ref()
            .unwrap()
            .reason;
        assert!(
            reason.starts_with("scx_lavd is running (not started by GameCore) and decides"),
            "{reason}"
        );
        // once it is gone, the mode and nice follow
        kernel_runs(&f, None);
        f.tick_at(4);
        assert_eq!(x3d(), "frequency");
        assert_eq!(memory.get(NICE, 20), "-3");
        assert!(f.daemon.status().games[0].settings[NICE].skipped.is_none());
        // a scheduler started by someone else: the same, with who
        kernel_runs(&f, Some("bpfland_1.0.9"));
        f.tick_at(5);
        assert_eq!(memory.get(NICE, 20), "0");
        let reason = f.daemon.status().games[0].settings[NICE]
            .skipped
            .clone()
            .unwrap()
            .reason;
        assert!(
            reason.starts_with("scx_bpfland is running (not started by GameCore)"),
            "{reason}"
        );
    }

    /// The sched_ext knob while scx.service runs: it offers nothing (`ScxKnob::refused`).
    struct ScxServiceRuns(FileKnob);

    impl Knob for ScxServiceRuns {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
        fn offers(&mut self, _value: &str) -> Result<(), String> {
            Err(knobs::scx_service_reason(false))
        }
    }

    #[test]
    fn a_scheduler_scx_service_runs_is_not_switched_and_decides_what_is_locked() {
        use crate::tasks::{Memory, NICE};
        let dir = TempDir::new("daemon-scx-service");
        let sys = dir.path().join("sys");
        fs::create_dir_all(dir.path().join("proc")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::write(sys.join("sched"), "none").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            knobs::SCHED_EXT.to_string(),
            Box::new(ScxServiceRuns(FileKnob::file(sys.join("sched")))),
        )];
        let start = Instant::now();
        let mut f = Fixture {
            daemon: daemon_with(knobs, dir.path(), SCX_GAMES, start),
            dir,
            start,
        };
        let memory = Memory::default();
        f.daemon.set_tasks(Tasks::with_threads(
            f.proc(),
            Box::new(memory.clone()),
            None,
            false,
        ));
        kernel_runs(&f, Some("cosmos_1.1.5_x86_64_unknown_linux_gnu"));
        fake_proc(&f.proc(), 10, &["/games/a.exe"]);
        f.tick_at(1);
        f.tick_at(2);
        // the profile's scx_lavd is not started, and nothing is written in its place
        assert_eq!(fs::read_to_string(sys.join("sched")).unwrap(), "none");
        let status = f.daemon.status();
        let skipped = status.settings[knobs::SCHED_EXT].skipped.clone().unwrap();
        assert_eq!(skipped.value, "scx_lavd/auto");
        assert!(
            skipped
                .reason
                .starts_with("schedulers are managed by scx.service"),
            "{}",
            skipped.reason
        );
        // what is locked is locked for the scheduler that runs, not for the one asked for
        assert_eq!(memory.get(NICE, 10), "0");
        let reason = status.games[0].settings[NICE]
            .skipped
            .clone()
            .unwrap()
            .reason;
        assert!(
            reason.starts_with("scx_cosmos is running (not started by GameCore)"),
            "{reason}"
        );
    }

    #[test]
    fn a_scheduler_ananicy_cpp_gets_in_the_way_of_is_not_started_and_said() {
        let mut f = Fixture::new(SCX_GAMES);
        let etc = f.dir.path().join("etc");
        fs::create_dir_all(etc.join("ananicy.d")).unwrap();
        // a rule for some other program: what it sets reaches the scheduler all the same
        fs::write(
            etc.join("ananicy.d/x.rules"),
            "{\"name\": \"helper\", \"nice\": 10}\n",
        )
        .unwrap();
        f.daemon.set_etc(etc);
        fake_proc(&f.proc(), 9, &["/usr/bin/ananicy-cpp", "start"]);
        fs::write(f.proc().join("9/comm"), "ananicy-cpp\n").unwrap();
        fake_proc(&f.proc(), 10, &["/games/a.exe"]);
        f.tick_at(1);
        assert_eq!(f.daemon.wanted().get(knobs::SCHED_EXT), None);
        let status = f.daemon.status();
        let skipped = status.games[0].settings[knobs::SCHED_EXT]
            .skipped
            .clone()
            .unwrap();
        assert_eq!(skipped.value, "scx_lavd/auto");
        assert!(
            skipped.reason.starts_with(
                "scx_lavd is not started while ananicy-cpp runs: ananicy-cpp sets nice for \
                 helper (rule in "
            ),
            "{}",
            skipped.reason
        );
        // ananicy-cpp stops: the scheduler starts with the next look
        fs::remove_dir_all(f.proc().join("9")).unwrap();
        f.daemon.set_config(Config::parse(SCX_GAMES).unwrap());
        f.tick_at(2);
        assert_eq!(
            f.daemon.wanted().get(knobs::SCHED_EXT).map(String::as_str),
            Some("scx_lavd/auto")
        );
    }

    #[test]
    fn what_ananicy_cpp_has_a_rule_for_is_said_with_the_game_and_left_to_it() {
        use crate::tasks::{Memory, IO_PRIORITY, NICE};
        let config = "grace = 0\nmin_uid = 0\n[default]\nx3d_mode = \"keep\"\n\
                      disable_split_lock = false\npower_profile = \"keep\"\n\
                      [games.\"a.exe\"]\nnice = -5\nio_priority = \"best-effort/0\"\n";
        let mut f = Fixture::new(config);
        let memory = Memory::default();
        f.daemon.set_tasks(Tasks::with_threads(
            f.proc(),
            Box::new(memory.clone()),
            None,
            false,
        ));
        let etc = f.dir.path().join("etc");
        fs::create_dir_all(etc.join("ananicy.d")).unwrap();
        fs::write(
            etc.join("ananicy.d/a.rules"),
            "{\"name\": \"a.exe\", \"nice\": 3}\n",
        )
        .unwrap();
        f.daemon.set_etc(etc);
        fake_proc(&f.proc(), 9, &["/usr/bin/ananicy-cpp", "start"]);
        fs::write(f.proc().join("9/comm"), "ananicy-cpp\n").unwrap();
        fake_proc(&f.proc(), 10, &["/games/a.exe"]);
        f.tick_at(1);
        // nice is ananicy-cpp's, the I/O priority GameCore's
        assert_eq!(memory.get(NICE, 10), "0");
        assert_eq!(memory.get(IO_PRIORITY, 10), "best-effort/0");
        let status = f.daemon.status();
        let game = &status.games[0];
        let reason = &game.settings[NICE].skipped.as_ref().unwrap().reason;
        assert!(
            reason.starts_with("ananicy-cpp sets this for a.exe (rule in "),
            "{reason}"
        );
        assert!(
            game.profile
                .contains("nice -5 (not set here: ananicy-cpp sets this for a.exe"),
            "{}",
            game.profile
        );
    }
}
