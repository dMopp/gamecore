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
use crate::profile::{PowerProfile, Resolved, Why};
use crate::{log, scanner, script, user};

struct ActiveGame {
    profile: Profile,
    /// Which profiles the game's profile was put together from.
    why: Why,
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
/// GameCore then changes no setting itself (README.md, "GameMode"). Start and stop commands
/// still run, because they are the user's own actions and GameMode has nothing like them.
pub const GAMEMODE_MESSAGE: &str = "GameCore changes no setting while a game is registered with \
     GameMode - for no game, also not for one started without GameMode. Start and stop commands \
     still run.";

/// What a user can do about it, one step per entry. Every statement is backed by GameMode's
/// own README and source (1.8.2) or by the source of the launcher it names; the README of
/// GameCore lists where.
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
    tuner: Tuner,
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
        Daemon {
            names: config.process_names(),
            steam_ids: config.steam_ids(),
            config,
            tuner,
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
                    .filter_map(|proc| scanner::classify(&proc, &names, &steam_ids, config))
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
                    before: describe(&game.profile, &self.tuner),
                    after: after.map(|profile| describe(&profile, &self.tuner)),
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

    /// The settings that do nothing on this machine (`Hardware::without_effect`), as found at
    /// start or on reload. The next scan stops writing them, or starts to.
    pub fn leave_alone(&mut self, settings: BTreeSet<String>) {
        self.tuner.leave_alone(settings);
    }

    /// The settings `force_settings` names, by the name of the setting (`Tuner::force`).
    pub fn force(&mut self, settings: &BTreeSet<String>) {
        self.tuner.force(settings);
    }

    /// Replace the configuration. A running game stays active and gets its new profile; the next
    /// scan brings the settings to what the profiles ask for now, so only the difference is
    /// written. No start or stop command runs for that.
    pub fn set_config(&mut self, config: Config) {
        self.names = config.process_names();
        self.steam_ids = config.steam_ids();
        self.tuner.set_free(config.free_names());
        self.config = config;
        let resolved: Vec<Resolved> = self
            .active
            .iter()
            .map(|(key, game)| self.config.resolve(key, self.regex_for(key, &game.pids)))
            .collect();
        let mut changed = Vec::new();
        for (game, Resolved { profile, why }) in self.active.values_mut().zip(resolved) {
            game.why = why;
            if profile != game.profile {
                game.label = label(&profile, game.uid);
                if !profile.ignore {
                    self.tuner.probe(profile.wishes().keys());
                    log::info(format!(
                        "new profile for running game {}: {}",
                        game.label,
                        describe(&profile, &self.tuner)
                    ));
                }
                game.profile = profile;
                if !game.profile.ignore {
                    changed.push(game_status(game, &self.tuner));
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
    /// first scan deals with that (see `tick`). README.md describes both under "Restarting or
    /// stopping the service while a game runs".
    pub fn resume(&mut self, file: PathBuf, now: Instant) {
        if let Ok(text) = fs::read_to_string(&file) {
            match serde_json::from_str::<Vec<SavedGame>>(&text) {
                Ok(saved) => {
                    for game in saved {
                        let Resolved { profile, why } = self
                            .config
                            .resolve(&game.key, self.regex_for(&game.key, &game.pids));
                        let label = label(&profile, game.uid);
                        log::info(format!(
                            "taking over from the previous run, no start command: {label}"
                        ));
                        let taken = ActiveGame {
                            profile,
                            why,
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
    /// what a scan decides for a game it sees for the first time.
    fn regex_for(&self, key: &str, pids: &[u32]) -> Option<usize> {
        pids.iter()
            .filter_map(|pid| scanner::read_proc(&self.proc_root, *pid, self.config.min_uid))
            .filter_map(|proc| scanner::classify(&proc, &self.names, &self.steam_ids, &self.config))
            .find(|hit| hit.key == key && !hit.ignored)
            .and_then(|hit| hit.regex)
    }

    /// One scan of /proc and everything that follows from it.
    pub fn tick(&mut self, now: Instant) {
        let procs = scanner::read_procs(&self.proc_root, self.config.min_uid);
        let gamemoded = scanner::gamemode_daemons(&procs);
        let found = scanner::detect(&procs, &self.names, &self.steam_ids, &self.config);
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
            let game = ActiveGame {
                label: label(&profile, detected.uid),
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
            self.tuner.probe(game.profile.wishes().keys());
            log::info(format!(
                "game started: {} (pid {}): {}; profile: {}",
                game.label,
                game.pids[0],
                describe(&game.profile, &self.tuner),
                game.why.describe()
            ));
            self.run_script("start", &game);
            let started = game_status(&game, &self.tuner);
            self.note(|| Event::Started(started));
            self.active.insert(key.clone(), game);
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
        let wanted = self.wanted();
        if self.watch_gamemode(gamemoded, !wanted.is_empty(), now) {
            self.tuner.step_aside();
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
            self.say_waiting();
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
            .filter_map(|game| Some((game, game.profile.scx_wish()?)))
            .collect();
        wishes.sort_by_key(|(game, _)| game.seq);
        wishes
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

    /// What the running games ask for together: the cache wins over the clock, a switch is on
    /// as soon as one game wants it, and of the power profiles the strongest wins
    /// ([`PowerProfile::strongest`]). A free setting and the sched_ext scheduler have no order
    /// of their values: the game that started first has them, until it ends and the next
    /// oldest one does ([`Daemon::scx_wishes`]).
    fn wanted(&self) -> BTreeMap<String, String> {
        let mut wanted = BTreeMap::new();
        let profiles = || self.active.values().map(|game| &game.profile);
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
        let mut by_age: Vec<&ActiveGame> = self.active.values().collect();
        by_age.sort_by_key(|game| game.seq);
        for game in by_age.into_iter().filter(|game| !game.profile.ignore) {
            for (name, value) in &game.profile.free {
                wanted.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
        wanted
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
            .values()
            .map(|game| game_status(game, &self.tuner))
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
fn describe(profile: &Profile, tuner: &Tuner) -> String {
    profile.describe_here(&tuner.not_written(&profile.wishes()))
}

/// A game as the status shows it.
fn game_status(game: &ActiveGame, tuner: &Tuner) -> GameStatus {
    GameStatus {
        key: game.profile.key.clone(),
        name: game.label.clone(),
        pids: game.pids.clone(),
        since: game.since,
        profile: describe(&game.profile, tuner),
        why: game.why.clone(),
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
    let key = &profile.key;
    if !is_appid(key) {
        return if profile.name.eq_ignore_ascii_case(key) {
            key.clone()
        } else {
            format!("{} ({key})", profile.name)
        };
    }
    let title = if profile.name != *key {
        Some(profile.name.clone())
    } else {
        user::lookup(uid).and_then(|user| scanner::steam_app_name(&user.home, key))
    };
    match title {
        Some(title) => format!("{title} (Steam {key})"),
        None => format!("Steam app {key}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knobs::{FileKnob, Knob};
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
        let mut tuner = tuner.with_free_knobs(Box::new(move |name| {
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
}
