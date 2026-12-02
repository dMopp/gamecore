//! Find running games by reading `/proc/<pid>/cmdline`.
//!
//! Two ways a process counts as a game:
//!
//! * Steam starts every game, native or Proton, below `reaper SteamLaunch AppId=<id> -- …`.
//!   That one process identifies the game exactly and lives as long as the game's process tree.
//!   A reaper with `Install=1` after the AppId runs the install scripts of a game (its
//!   redistributables, through `iscriptevaluator.exe`) after an update or before the first
//!   start; it is no game, and nothing below it is.
//! * Anything else is recognised by program name (under Wine the name of the `.exe`), and only
//!   if the configuration knows it: the name has a game profile, or a regex profile matches
//!   the name or the command line.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::config::Config;
use crate::steamapps::{self, AppType, SteamApps};

#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: u32,
    pub uid: u32,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub uid: u32,
    pub pids: Vec<u32>,
    /// The regex profile that won for the first of these processes (index into
    /// `Config::regex`). It is part of the game's profile, see `Config::resolve`.
    pub regex: Option<usize>,
}

/// What one process is to GameCore.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Game key: the Steam AppId, for everything else the program name.
    pub key: String,
    /// The regex profile that won for this process (index into `Config::regex`).
    pub regex: Option<usize>,
    /// The configuration says that this is not a game.
    pub ignored: bool,
    /// It is not a game because Steam calls it an application or a tool (`steamapps`).
    pub steam_type: Option<AppType>,
}

/// One process as `/proc/<pid>` shows it. None: it is gone, has no command line, or belongs
/// to a user below `min_uid`. A process can end between any two steps; that is not an error.
pub fn read_proc(proc_root: &Path, pid: u32, min_uid: u32) -> Option<Proc> {
    read_proc_into(proc_root, pid, min_uid, &mut Vec::new())
}

/// `read_proc` with the command line read into `buf`, so that a scan of every process gets
/// by with one buffer.
fn read_proc_into(proc_root: &Path, pid: u32, min_uid: u32, buf: &mut Vec<u8>) -> Option<Proc> {
    let mut path = proc_root.join(pid.to_string());
    let meta = fs::metadata(&path).ok()?;
    if meta.uid() < min_uid {
        return None;
    }
    path.push("cmdline");
    read_file(&path, buf).ok()?;
    parse_cmdline(pid, meta.uid(), buf)
}

/// The process whose `/proc/<pid>/cmdline` is `cmdline`; None without a command line (a
/// kernel thread, a process that has ended but is not collected yet).
pub fn parse_cmdline(pid: u32, uid: u32, cmdline: &[u8]) -> Option<Proc> {
    let mut argv: Vec<String> = cmdline
        .split(|b| *b == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    if argv.last().is_some_and(|last| last.is_empty()) {
        argv.pop();
    }
    argv.first()
        .is_some_and(|first| !first.is_empty())
        .then_some(Proc { pid, uid, argv })
}

/// Every process of a regular user (uid >= min_uid) that has a command line.
pub fn read_procs(proc_root: &Path, min_uid: u32) -> Vec<Proc> {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut procs: Vec<Proc> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| read_proc_into(proc_root, pid, min_uid, &mut buf))
        .collect();
    procs.sort_by_key(|proc| proc.pid);
    procs
}

/// The whole of a file into `buf`. Unlike `fs::read` it does not ask for the size and position
/// first, which a file in /proc does not know (it says 0), and it reads in pieces large enough
/// for a usual command line, so that most files take one read and the one that finds the end.
fn read_file(path: &Path, buf: &mut Vec<u8>) -> std::io::Result<()> {
    buf.clear();
    let mut file = fs::File::open(path)?;
    let mut piece = [0u8; 4096];
    loop {
        match file.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(count) => buf.extend_from_slice(&piece[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn basename(arg: &str) -> &str {
    arg.rsplit(['/', '\\']).next().unwrap_or(arg)
}

/// The program of a process that has rewritten its title as `name: what it does`
/// (`sshd-session: alice@pts/0`, `postgres: checkpointer`): the name. A path holds no ": "
/// before its last part, so only a plain word counts.
fn retitled(arg: &str) -> Option<&str> {
    let (name, _) = arg.split_once(": ")?;
    (!name.is_empty() && !name.contains(['/', '\\']) && !name.contains(char::is_whitespace))
        .then_some(name)
}

/// Wine sometimes puts the whole Windows command line into argv[0]: `C:\Games\Foo.exe -arg`.
fn exe_inside(arg: &str) -> Option<String> {
    let lower = arg.to_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find(".exe") {
        let end = from + pos + ".exe".len();
        let ends_word = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == '"');
        if ends_word {
            let start = lower[..end].rfind(['/', '\\']).map_or(0, |i| i + 1);
            return Some(lower[start..end].to_string());
        }
        from = end;
    }
    None
}

/// Programs whose job is to run the Windows executable named in their arguments.
const WINE_LOADERS: [&str; 5] = [
    "wine",
    "wine64",
    "wine-preloader",
    "wine64-preloader",
    "wineloader",
];

/// Lower-case name a profile is matched against: the program itself.
///
/// Wine shows a Windows program under its own name (`C:\…\Wow.exe` is argv[0]), so that is the
/// normal case. Arguments are only looked at for a Wine loader; a wrapper, a file manager or
/// `ls` that merely mentions `Wow.exe` is not Wow.
pub fn process_name(argv: &[String]) -> String {
    let first = argv.first().map(String::as_str).unwrap_or("");
    let first = retitled(first).unwrap_or(first);
    let program = basename(first).to_lowercase();
    if program.ends_with(".exe") {
        return program;
    }
    if let Some(exe) = exe_inside(first) {
        return exe;
    }
    if WINE_LOADERS.contains(&program.as_str()) {
        let named = argv[1..]
            .iter()
            .map(|arg| basename(arg).to_lowercase())
            .find(|base| base.ends_with(".exe"));
        if let Some(exe) = named {
            return exe;
        }
    }
    program
}

pub fn steam_appid(argv: &[String]) -> Option<&str> {
    if argv.len() > 2 && argv[1] == "SteamLaunch" {
        let id = argv[2].strip_prefix("AppId=")?;
        if crate::config::is_appid(id) {
            return Some(id);
        }
    }
    None
}

/// Is this the reaper Steam runs the install scripts of a game under
/// (`reaper SteamLaunch AppId=<id> Install=1 -- …`)? Steam puts the key between the AppId and
/// the `--` that starts the command; the game itself is started without it.
pub fn steam_install(argv: &[String]) -> bool {
    argv.get(1).is_some_and(|arg| arg == "SteamLaunch")
        && argv[2..].iter().take_while(|arg| *arg != "--").any(|arg| {
            arg.strip_prefix("Install=")
                .is_some_and(|value| value != "0")
        })
}

/// Decide whether a process belongs to a game, and to which.
///
/// A Steam game is keyed by its AppId, anything else by its program name. Regex profiles are
/// matched against the process that identifies the game: for a Steam game that is the reaper
/// (a name pattern sees `reaper`, a command line pattern the whole launch line), otherwise the
/// program itself. Without Steam, a process is only a candidate if its name has a game
/// profile or a regex profile matches it.
///
/// Two rules follow from that: a game found through a regex profile is keyed by its program
/// name, and for a Steam game the patterns see the reaper.
///
/// An app that Steam itself calls an application or a tool (Wallpaper Engine, SteamVR) is no
/// game, unless `steam_non_games` is off or a game profile names its AppId: then the profile
/// decides, as it does for every other key.
pub fn classify(
    proc: &Proc,
    names: &BTreeSet<String>,
    steam_ids: &BTreeSet<String>,
    config: &Config,
    steam: &SteamApps,
) -> Option<Hit> {
    // the install scripts of a Steam game: no game, whatever a profile matches
    if steam_install(&proc.argv) {
        return None;
    }
    let name = process_name(&proc.argv);
    let regex = config.regex.winner(&name, &proc.argv);
    let appid = steam_appid(&proc.argv);
    let key = match appid {
        Some(id) if config.detect_steam || steam_ids.contains(id) => id.to_string(),
        Some(_) => return None,
        None if regex.is_some() || names.contains(&name) => name,
        None => return None,
    };
    let steam_type = appid
        .filter(|_| config.steam_non_games && !config.games.contains_key(&key))
        .and_then(|id| steam.app_type(proc.uid, id));
    let ignored = steam_type.is_some() || config.ignored(&key, regex);
    Some(Hit {
        key,
        regex,
        ignored,
        steam_type,
    })
}

/// Group the running processes by game key (Steam AppId or program name). Processes the
/// configuration ignores are left out; the first process of a game decides its regex profile.
/// That also holds when processes of one game match different regex profiles: the first one
/// decides for as long as the game runs.
pub fn detect(
    procs: &[Proc],
    names: &BTreeSet<String>,
    steam_ids: &BTreeSet<String>,
    config: &Config,
    steam: &SteamApps,
) -> BTreeMap<String, Detected> {
    let mut found: BTreeMap<String, Detected> = BTreeMap::new();
    for proc in procs {
        let Some(hit) = classify(proc, names, steam_ids, config, steam) else {
            continue;
        };
        if hit.ignored {
            continue;
        }
        found
            .entry(hit.key)
            .or_insert_with(|| Detected {
                uid: proc.uid,
                pids: Vec::new(),
                regex: hit.regex,
            })
            .pids
            .push(proc.pid);
    }
    found
}

/// Program name of the daemon of Feral GameMode.
const GAMEMODE_DAEMON: &str = "gamemoded";

/// The `gamemoded` processes among `procs`, each as (uid, pid).
///
/// They are whom GameCore asks whether GameMode is in use (docs/gamemode.md): the
/// process alone does not tell, because GameMode starts its daemon on the first request (D-Bus
/// activation) and the daemon then stays until it is stopped or the user's session ends,
/// whether a game is registered with it or not. `procs` holds the processes of regular users
/// only, see `read_procs`.
pub fn gamemode_daemons(procs: &[Proc]) -> Vec<(u32, u32)> {
    procs
        .iter()
        .filter(|proc| {
            proc.argv
                .first()
                .is_some_and(|first| basename(first) == GAMEMODE_DAEMON)
        })
        .map(|proc| (proc.uid, proc.pid))
        .collect()
}

/// All Windows executables currently running, to find the name to put into the config.
pub fn exe_names(procs: &[Proc]) -> BTreeMap<String, Vec<u32>> {
    let mut names: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for proc in procs {
        let name = process_name(&proc.argv);
        if name.ends_with(".exe") {
            names.entry(name).or_default().push(proc.pid);
        }
    }
    names
}

pub fn read_environ(proc_root: &Path, pid: u32) -> HashMap<String, String> {
    let Ok(raw) = fs::read(proc_root.join(pid.to_string()).join("environ")) else {
        return HashMap::new();
    };
    raw.split(|b| *b == 0)
        .filter_map(|entry| {
            let entry = String::from_utf8_lossy(entry);
            let (name, value) = entry.split_once('=')?;
            Some((name.to_string(), value.to_string()))
        })
        .collect()
}

/// When a process started, in clock ticks since boot. A pid is handed out again after its
/// process is gone; pid and start time together name one process for good.
pub fn start_time(proc_root: &Path, pid: u32) -> Option<u64> {
    let stat = fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
    parse_start_time(&String::from_utf8_lossy(&stat))
}

/// Field 22 of `/proc/<pid>/stat`. Field 2 is the program name in parentheses and may itself
/// hold spaces and parentheses, so the fields are counted from the last `)`.
fn parse_start_time(stat: &str) -> Option<u64> {
    let after_name = &stat[stat.rfind(')')? + 1..];
    // after the name: field 3 comes first, so field 22 is the twentieth
    after_name.split_ascii_whitespace().nth(19)?.parse().ok()
}

/// Title of a Steam game from the app manifest in one of the user's library folders, if readable.
/// Steam may live in any of the places `steamapps::steam_roots` names, Flatpak's included.
pub fn steam_app_name(home: &Path, appid: &str) -> Option<String> {
    let read = |path: &Path| {
        steamapps::read_regular(path)
            .ok()
            .map(|data| String::from_utf8_lossy(&data).into_owned())
    };
    let mut libraries = Vec::new();
    for root in steamapps::steam_roots(home) {
        let steam = root.join("steamapps");
        if let Some(text) = read(&steam.join("libraryfolders.vdf")) {
            for line in text.lines() {
                if let Some(path) = vdf_value(line, "path") {
                    libraries.push(Path::new(&path).join("steamapps"));
                }
            }
        }
        libraries.push(steam);
    }
    libraries.iter().find_map(|library| {
        let text = read(&library.join(format!("appmanifest_{appid}.acf")))?;
        text.lines().find_map(|line| vdf_value(line, "name"))
    })
}

/// `"key"    "value"` on one line of a Valve KeyValues file.
fn vdf_value(line: &str, key: &str) -> Option<String> {
    let mut parts = line.trim().split('"');
    // "key"<tabs>"value" splits into: "", key, tabs, value, ""
    (parts.next()?.is_empty() && parts.next()? == key).then_some(())?;
    parts.next()?;
    let value = parts.next()?;
    (!value.is_empty()).then(|| value.replace("\\\\", "\\"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fake_proc, TempDir};

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// What `detect` finds among `procs` under the configuration `toml`.
    fn games(procs: &[Proc], toml: &str) -> BTreeMap<String, Detected> {
        let config = Config::parse(toml).unwrap();
        detect(
            procs,
            &config.process_names(),
            &config.steam_ids(),
            &config,
            &SteamApps::none(),
        )
    }

    fn proc(pid: u32, parts: &[&str]) -> Proc {
        Proc {
            pid,
            uid: 1000,
            argv: argv(parts),
        }
    }

    #[test]
    fn a_rewritten_process_title_is_named_by_its_program() {
        for (title, name) in [
            ("sshd-session: alice@pts/0", "sshd-session"),
            ("sshd-session: alice@notty", "sshd-session"),
            ("postgres: checkpointer", "postgres"),
        ] {
            assert_eq!(process_name(&argv(&[title])), name, "{title}");
        }
        // a path or a Windows path is no title, even with a colon in it
        assert_eq!(
            process_name(&argv(&[r"C:\Games\Foo: The Game\foo.exe"])),
            "foo.exe"
        );
        assert_eq!(
            process_name(&argv(&["/home/alice/My Games: old/run"])),
            "run"
        );
    }

    #[test]
    fn names_of_wine_and_native_processes() {
        // Wine: the Windows path is argv[0]
        assert_eq!(
            process_name(&argv(&[
                r"C:\Program Files (x86)\World of Warcraft\_forever_\Wow.exe",
                "-launcherlogin"
            ])),
            "wow.exe"
        );
        // wine64 as the program, the game as an argument
        assert_eq!(
            process_name(&argv(&[
                "/usr/bin/wine64",
                r"C:\Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
                "--fullscreen"
            ])),
            "cyberpunk2077.exe"
        );
        // the whole command line in one argument
        assert_eq!(
            process_name(&argv(&[
                r"Z:\games\Heroes of the Storm\HeroesOfTheStorm_x64.exe -uid hero"
            ])),
            "heroesofthestorm_x64.exe"
        );
        assert_eq!(
            process_name(&argv(&["/usr/bin/umu-run", "--gameid", "1234"])),
            "umu-run"
        );
        assert_eq!(process_name(&argv(&["factorio"])), "factorio");
        // ".exe" in the middle of a word is not an executable name
        assert_eq!(process_name(&argv(&["/opt/my.exemplar/run"])), "run");
    }

    #[test]
    fn an_exe_named_only_as_an_argument_is_not_that_program() {
        // wrappers and unrelated tools carry the game's path as an argument
        assert_eq!(
            process_name(&argv(&["python3", "/usr/bin/umu-run", r"C:\WoW\Wow.exe"])),
            "python3"
        );
        assert_eq!(
            process_name(&argv(&["ls", "-l", "/games/WoW/Wow.exe"])),
            "ls"
        );
        assert_eq!(
            process_name(&argv(&[
                "/usr/bin/bwrap",
                "--bind",
                "/",
                "/",
                r"C:\WoW\Wow.exe"
            ])),
            "bwrap"
        );
        // a Wine loader is the exception: it runs the program named in its arguments
        assert_eq!(
            process_name(&argv(&[
                "/opt/wine/bin/wine64-preloader",
                "/opt/wine/bin/wine64",
                r"C:\WoW\Wow.exe"
            ])),
            "wow.exe"
        );
    }

    #[test]
    fn steam_games_are_identified_by_the_reaper() {
        let reaper = argv(&[
            "/home/u/.local/share/Steam/ubuntu12_32/reaper",
            "SteamLaunch",
            "AppId=3493540",
            "--",
            "/x/game",
        ]);
        assert_eq!(steam_appid(&reaper), Some("3493540"));
        // a shell that merely mentions the words is not a game
        assert_eq!(
            steam_appid(&argv(&["bash", "-c", "grep SteamLaunch AppId=1"])),
            None
        );
        assert_eq!(
            steam_appid(&argv(&["reaper", "SteamLaunch", "AppId=abc"])),
            None
        );
    }

    #[test]
    fn proton_and_the_steam_runtimes_are_no_games_of_their_own() {
        // The processes of a Proton game as Steam starts it (the launch line has the form Steam
        // records in logs/gameprocess_log.txt). Proton, the Steam Linux Runtime and the
        // Steamworks Common Redistributables are apps of their own on Steam (1493710, 1628350,
        // 228980), but Steam runs them inside the game's launch line, below the game's AppId:
        // they never get a reaper of their own.
        let steam = "/home/u/.local/share/Steam";
        let sniper = format!("{steam}/steamapps/common/SteamLinuxRuntime_sniper");
        let proton = format!("{steam}/steamapps/common/Proton - Experimental");
        let game = format!(r"{steam}/steamapps/common/Oaken Tower/oakenTower.exe");
        let reaper = [
            format!("{steam}/ubuntu12_32/reaper"),
            "SteamLaunch".to_string(),
            "AppId=3400960".to_string(),
            "--".to_string(),
            format!("{sniper}/_v2-entry-point"),
            "--verb=waitforexitandrun".to_string(),
            "--".to_string(),
            format!("{proton}/proton"),
            "waitforexitandrun".to_string(),
            game.clone(),
        ];
        let reaper: Vec<&str> = reaper.iter().map(String::as_str).collect();
        let wrapper = format!("{steam}/ubuntu12_32/steam-launch-wrapper");
        let vessel = format!("{sniper}/pressure-vessel/bin/pressure-vessel-wrap");
        let python = format!("{proton}/proton");
        let wineserver = format!("{proton}/files/bin/wineserver");
        // the first start of a game runs the install scripts of the redistributables, through
        // Proton, below the same reaper
        let scripts =
            format!(r"{steam}/legacycompat/iscriptevaluator.exe --get-current-step 3400960");
        let procs = [
            proc(10, &[&wrapper, "--", &reaper.join(" ")]),
            proc(11, &reaper),
            proc(12, &[&vessel, "--", &python, "waitforexitandrun", &game]),
            proc(13, &["python3", &python, "waitforexitandrun", &game]),
            proc(14, &[&wineserver]),
            proc(15, &[r"C:\windows\system32\services.exe"]),
            proc(
                16,
                &[r"Z:\home\u\.local\share\Steam\steamapps\common\Oaken Tower\oakenTower.exe"],
            ),
            proc(17, &[&scripts]),
        ];
        let found = games(&procs, "");
        assert_eq!(found.keys().collect::<Vec<_>>(), ["3400960"]);
        assert_eq!(found["3400960"].pids, [11]);
        // also with the Wine template, which counts every other Windows program as a game
        let found = games(&procs, include_str!("templates/wine.toml"));
        assert_eq!(found.keys().collect::<Vec<_>>(), ["3400960"]);
    }

    /// The processes of the install scripts Steam runs for a Proton game after an update or
    /// before its first start, as compat_log.txt records the launch line (Super Fantasy
    /// Kingdom, Proton-CachyOS, Steam Linux Runtime 4): a reaper of its own with `Install=1`.
    fn install_scripts(appid: &str, first_pid: u32) -> Vec<Proc> {
        let steam = "/home/u/.local/share/Steam";
        let runtime = format!("{steam}/steamapps/common/SteamLinuxRuntime_4");
        let proton = format!("{steam}/compatibilitytools.d/Proton-CachyOS Latest-x86_64_v3");
        let evaluator = format!("{steam}/legacycompat/iscriptevaluator.exe");
        let script = format!(r"legacycompat\evaluatorscript_{appid}.vdf");
        let reaper = vec![
            format!("{steam}/ubuntu12_32/steamrt64/reaper"),
            "SteamLaunch".to_string(),
            format!("AppId={appid}"),
            "Install=1".to_string(),
            "--".to_string(),
            format!("{runtime}/_v2-entry-point"),
            "--verb=run".to_string(),
            "--".to_string(),
            format!("{proton}/proton"),
            "run".to_string(),
            evaluator.clone(),
            script.clone(),
        ];
        let line: Vec<&str> = reaper.iter().map(String::as_str).collect();
        let wrapper = format!("{steam}/ubuntu12_32/steamrt64/steam-launch-wrapper");
        let python = format!("{proton}/proton");
        [
            vec![wrapper.as_str(), "--", &reaper.join(" ")],
            line,
            vec!["python3", &python, "run", &evaluator, &script],
            vec![r"Z:\home\u\.local\share\Steam\legacycompat\iscriptevaluator.exe", &script],
            // what the script runs: the redistributables of the game
            vec![
                r"C:\Program Files (x86)\Steam\steamapps\common\Steamworks Shared\_CommonRedist\vcredist\2022\VC_redist.x64.exe",
                "/install",
                "/quiet",
            ],
            vec![r"C:\windows\system32\msiexec.exe", "/V"],
        ]
        .iter()
        .enumerate()
        .map(|(index, argv)| proc(first_pid + index as u32, argv))
        .collect()
    }

    #[test]
    fn the_install_scripts_of_a_steam_game_are_no_game() {
        let procs = install_scripts("2289750", 110110);
        assert!(steam_install(&procs[1].argv));
        assert_eq!(steam_appid(&procs[1].argv), Some("2289750"));
        assert!(games(&procs, "").is_empty(), "{:?}", games(&procs, ""));
        // not through the Wine template either (iscriptevaluator, the redistributables), nor
        // because the AppId has a game profile
        for toml in [
            include_str!("templates/wine.toml"),
            "[games.2289750]\nname = \"Super Fantasy Kingdom\"",
        ] {
            let found = games(&procs, toml);
            assert!(found.is_empty(), "{toml}: {found:?}");
        }
        // only Install=1 makes it one; Install=0 and other words after the AppId do not
        let launch = |extra: &str| {
            argv(&[
                "reaper",
                "SteamLaunch",
                "AppId=1",
                extra,
                "--",
                "game",
                "Install=1",
            ])
        };
        assert!(!steam_install(&launch("Install=0")));
        assert!(!steam_install(&launch("Foo=1")));
        assert!(!steam_install(&argv(&["reaper", "SteamLaunch"])));
        assert!(!steam_install(&argv(&["Install=1"])));
    }

    #[test]
    fn the_install_scripts_before_the_first_start_then_the_game() {
        let steam = "/home/u/.local/share/Steam";
        let game = |pid| {
            proc(
                pid,
                &[
                    &format!("{steam}/ubuntu12_32/steamrt64/reaper"),
                    "SteamLaunch",
                    "AppId=2289750",
                    "--",
                    &format!("{steam}/steamapps/common/SteamLinuxRuntime_4/_v2-entry-point"),
                    "--verb=waitforexitandrun",
                    "--",
                    "proton",
                    "waitforexitandrun",
                    &format!(r"{steam}/steamapps/common/Super Fantasy Kingdom/SFK.exe"),
                ],
            )
        };
        let wine = include_str!("templates/wine.toml");
        // first the scripts alone: nothing
        let scripts = install_scripts("2289750", 200);
        assert!(games(&scripts, wine).is_empty());
        // Steam starts the game while the scripts are still there: the game, by its own reaper
        let mut both = scripts.clone();
        both.push(game(300));
        let found = games(&both, wine);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["2289750"]);
        assert_eq!(found["2289750"].pids, [300]);
        // and once the scripts are done, the game goes on
        let found = games(&[game(300)], wine);
        assert_eq!(found["2289750"].pids, [300]);
    }

    #[test]
    fn command_lines_are_read_whole_and_each_on_its_own() {
        // one scan reads every command line into the same buffer: a long one before a short
        // one must leave nothing of itself behind, and one longer than a piece is read whole
        let dir = TempDir::new("scan-long");
        let long = format!("--{}", "x".repeat(10_000));
        fake_proc(dir.path(), 200, &["wine", &long, r"C:\Games\Long.exe"]);
        fake_proc(dir.path(), 201, &["bash"]);
        fake_proc(dir.path(), 202, &["", "no program"]);
        let procs = read_procs(dir.path(), 0);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].argv, ["wine", long.as_str(), r"C:\Games\Long.exe"]);
        assert_eq!(procs[1].argv, ["bash"]);
        assert_eq!(read_proc(dir.path(), 201, 0).unwrap().argv, ["bash"]);
        assert!(read_proc(dir.path(), 203, 0).is_none());
    }

    #[test]
    fn detection_groups_processes_by_game() {
        let dir = TempDir::new("scan");
        fake_proc(
            dir.path(),
            100,
            &["reaper", "SteamLaunch", "AppId=427520", "--", "factorio"],
        );
        fake_proc(dir.path(), 101, &[r"C:\WoW\Wow.exe"]);
        fake_proc(dir.path(), 102, &["python", "umu-run", r"C:\WoW\Wow.exe"]);
        fake_proc(dir.path(), 103, &[r"C:\Battle.net\Battle.net.exe"]);
        fake_proc(dir.path(), 104, &["bash"]);
        let procs = read_procs(dir.path(), 0);
        assert_eq!(procs.len(), 5);

        let found = games(&procs, "[games.\"Wow.exe\"]");
        assert_eq!(found.keys().collect::<Vec<_>>(), ["427520", "wow.exe"]);
        // 102 is the umu wrapper that only names Wow.exe; the game is 101 alone
        assert_eq!(found["wow.exe"].pids, [101]);
        assert_eq!(found["wow.exe"].regex, None);

        // Steam detection off: only listed AppIds count
        let unlisted = "detect_steam = false\n[games.\"wow.exe\"]";
        assert!(!games(&procs, unlisted).contains_key("427520"));
        let listed = "detect_steam = false\n[games.427520]";
        assert!(games(&procs, listed).contains_key("427520"));

        let exes = exe_names(&procs);
        assert_eq!(
            exes.keys().collect::<Vec<_>>(),
            ["battle.net.exe", "wow.exe"]
        );
    }

    const WINE: &str = r#"
        [[regex]]
        name = "launchers"
        pattern = '^(battle\.net|agent)\.exe$'
        priority = 10
        ignore = true

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
    "#;

    #[test]
    fn a_regex_profile_makes_matching_programs_games_keyed_by_their_name() {
        let procs = [
            proc(10, &[r"C:\Battle.net\Battle.net.exe"]),
            proc(11, &[r"C:\Battle.net\Agent.exe", "--session=1"]),
            proc(12, &[r"C:\WoW\_retail_\Wow.exe", "-launcherlogin"]),
            proc(13, &[r"C:\Hots\HeroesOfTheStorm_x64.exe"]),
            proc(14, &[r"C:\WoW\_retail_\Wow.exe", "-second"]),
            proc(15, &["bash", "-c", "ls Wow.exe"]),
        ];
        let found = games(&procs, WINE);
        // two programs match the same pattern: two games; the launchers are none
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["heroesofthestorm_x64.exe", "wow.exe"]
        );
        assert_eq!(found["wow.exe"].pids, [12, 14]);
        assert_eq!(found["wow.exe"].regex, Some(1));

        // the launcher is seen, but marked as no game
        let config = Config::parse(WINE).unwrap();
        let none = BTreeSet::new();
        assert_eq!(
            classify(&procs[0], &none, &none, &config, &SteamApps::none()),
            Some(Hit {
                key: "battle.net.exe".to_string(),
                regex: Some(0),
                ignored: true,
                steam_type: None,
            })
        );
        assert_eq!(
            classify(&procs[5], &none, &none, &config, &SteamApps::none()),
            None
        );
    }

    #[test]
    fn a_game_profile_decides_over_the_regex_profile_for_its_name() {
        let procs = [
            proc(10, &[r"C:\Battle.net\Battle.net.exe"]),
            proc(11, &[r"C:\Battle.net\Agent.exe"]),
            proc(12, &[r"C:\WoW\Wow.exe"]),
        ];
        let config = format!(
            "{WINE}\n[games.\"Agent.exe\"]\nname = \"Agent\"\n[games.\"wow.exe\"]\nignore = true"
        );
        // listed: a game again although the launcher pattern ignores it; wow.exe is taken out
        let found = games(&procs, &config);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["agent.exe"]);
        // the regex profile that matched is still part of the game's profile
        assert_eq!(found["agent.exe"].regex, Some(0));
    }

    #[test]
    fn regex_profiles_see_the_reaper_of_a_steam_game() {
        let reaper = [
            "/home/u/.local/share/Steam/ubuntu12_32/reaper",
            "SteamLaunch",
            "AppId=1091500",
            "--",
            "/home/u/.local/share/Steam/steamapps/common/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe",
        ];
        let procs = [proc(20, &reaper)];
        // a name pattern sees "reaper", not the game: the .exe pattern does not apply
        let found = games(&procs, WINE);
        assert_eq!(found["1091500"].regex, None);

        let by_name = "[[regex]]\nname = \"steam\"\npattern = '^reaper$'";
        assert_eq!(games(&procs, by_name)["1091500"].regex, Some(0));

        // a command line pattern sees the whole launch line with the game's path
        let by_path = "[[regex]]\nname = \"cp\"\ntarget = \"cmdline\"\npattern = 'Cyberpunk 2077/'";
        assert_eq!(games(&procs, by_path)["1091500"].regex, Some(0));

        // ignore works for Steam games too; the AppId's own profile brings the game back
        let ignored = format!("{by_path}\nignore = true");
        assert!(games(&procs, &ignored).is_empty());
        let listed = format!("{ignored}\n[games.1091500]");
        assert_eq!(games(&procs, &listed)["1091500"].regex, Some(0));

        // Steam detection off: a regex profile does not make an unlisted Steam game a game
        let off = format!("detect_steam = false\n{by_name}");
        assert!(games(&procs, &off).is_empty());
    }

    #[test]
    fn processes_of_one_name_are_judged_one_by_one() {
        // same program name, but only one of them lives in a Steam library
        let procs = [
            proc(30, &[r"Z:\lib\steamapps\common\Foo\Launcher.exe"]),
            proc(31, &[r"C:\Games\Bar\Launcher.exe"]),
        ];
        let config = r#"
            [[regex]]
            name = "steam-library"
            target = "cmdline"
            pattern = '\\steamapps\\'
            priority = 10
            ignore = true
            [[regex]]
            name = "wine"
            pattern = '\.exe$'
        "#;
        let found = games(&procs, config);
        assert_eq!(found["launcher.exe"].pids, [31]);
        assert_eq!(found["launcher.exe"].regex, Some(1));
    }

    #[test]
    fn names_with_spaces_unicode_and_capitals_are_matched() {
        let procs = [
            proc(
                40,
                &[r"C:\Spiele\Schöne Grüße\ÄRGER im Büro.EXE", "-fenster"],
            ),
            proc(41, &["/opt/games/Über Spiel/über-spiel", "--vollbild"]),
        ];
        let config = r#"
            [[regex]]
            name = "umlaut"
            pattern = '^ärger .*\.exe$'
            [games."Über-Spiel"]
        "#;
        let found = games(&procs, config);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["ärger im büro.exe", "über-spiel"]
        );
        // the path with spaces is one argument; the command line joins arguments with spaces
        let by_path = "[[regex]]\nname = \"p\"\ntarget = \"cmdline\"\npattern = 'Grüße\\\\ÄRGER im Büro\\.EXE -fenster$'";
        assert_eq!(games(&procs, by_path)["ärger im büro.exe"].pids, [40]);
    }

    #[test]
    fn gamemode_is_found_by_its_daemon_and_by_nothing_that_only_mentions_it() {
        let procs = [
            // as NixOS and other distributions start it, with and without -d
            proc(50, &["/nix/store/abc-gamemode-1.8.2/bin/gamemoded"]),
            Proc {
                pid: 51,
                uid: 1001,
                argv: argv(&["/usr/bin/gamemoded", "-d"]),
            },
            // a game started through GameMode, its helpers, and people talking about it
            proc(52, &["/usr/bin/gamemoderun", "./game"]),
            proc(53, &["/usr/libexec/cpugovctl", "set", "performance"]),
            proc(54, &["vim", "gamemoded"]),
            proc(55, &["/opt/gamemoded/run"]),
            proc(56, &["journalctl", "--user", "-u", "gamemoded.service"]),
            proc(57, &["gamemoded.sh"]),
        ];
        assert_eq!(gamemode_daemons(&procs), [(1000, 50), (1001, 51)]);
        assert!(gamemode_daemons(&procs[2..]).is_empty());
    }

    #[test]
    fn a_gamemode_daemon_below_min_uid_does_not_count() {
        // read_procs leaves out system users, so their gamemoded is never looked at
        let dir = TempDir::new("gamemode-uid");
        fake_proc(dir.path(), 60, &["/usr/bin/gamemoded"]);
        assert_eq!(gamemode_daemons(&read_procs(dir.path(), 0)).len(), 1);
        assert!(gamemode_daemons(&read_procs(dir.path(), u32::MAX)).is_empty());
    }

    #[test]
    fn min_uid_hides_other_users() {
        let dir = TempDir::new("uid");
        fake_proc(dir.path(), 100, &["reaper", "SteamLaunch", "AppId=1"]);
        assert!(read_procs(dir.path(), u32::MAX).is_empty());
    }

    #[test]
    fn steam_title_comes_from_the_app_manifest() {
        let dir = TempDir::new("steam");
        let apps = dir.path().join(".local/share/Steam/steamapps");
        fs::create_dir_all(&apps).unwrap();
        let other = dir.path().join("lib2/steamapps");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            apps.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                dir.path().join("lib2").display()
            ),
        )
        .unwrap();
        fs::write(
            other.join("appmanifest_3493540.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"3493540\"\n\t\"name\"\t\t\"Transport Fever 3\"\n}\n",
        )
        .unwrap();
        assert_eq!(
            steam_app_name(dir.path(), "3493540").as_deref(),
            Some("Transport Fever 3")
        );
        assert_eq!(steam_app_name(dir.path(), "1"), None);
    }

    #[test]
    fn steam_title_comes_from_a_flatpak_steam_too() {
        let dir = TempDir::new("steam");
        let apps = dir
            .path()
            .join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps");
        fs::create_dir_all(&apps).unwrap();
        fs::write(
            apps.join("appmanifest_431960.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"431960\"\n\t\"name\"\t\t\"Wallpaper Engine\"\n}\n",
        )
        .unwrap();
        assert_eq!(
            steam_app_name(dir.path(), "431960").as_deref(),
            Some("Wallpaper Engine")
        );
    }

    #[test]
    fn apps_steam_calls_an_application_or_a_tool_are_no_games() {
        let home = TempDir::new("steam");
        let cache = home.path().join(".local/share/Steam/appcache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(
            cache.join("appinfo.vdf"),
            steamapps::fixture::single(
                41,
                &[
                    (431960, Some("Application")),
                    (250820, Some("Tool")),
                    (1942280, Some("Game")),
                ],
            ),
        )
        .unwrap();
        let dir = home.path().to_path_buf();
        let steam = SteamApps::with_homes(move |uid| (uid == 1000).then(|| dir.clone()));
        let reaper = |pid, appid: &str| {
            proc(
                pid,
                &[
                    "reaper",
                    "SteamLaunch",
                    &format!("AppId={appid}"),
                    "--",
                    "x",
                ],
            )
        };
        let procs = [
            reaper(1, "431960"),
            reaper(2, "250820"),
            reaper(3, "1942280"),
            reaper(4, "77"),
        ];
        let found = |toml: &str| {
            let config = Config::parse(toml).unwrap();
            detect(
                &procs,
                &config.process_names(),
                &config.steam_ids(),
                &config,
                &steam,
            )
            .into_keys()
            .collect::<Vec<_>>()
        };
        // Wallpaper Engine and SteamVR are no games; a game and an app Steam does not know are
        assert_eq!(found(""), ["1942280", "77"]);
        // the reason is told
        let config = Config::parse("").unwrap();
        let none = BTreeSet::new();
        let hit = classify(&procs[0], &none, &none, &config, &steam).unwrap();
        assert!(hit.ignored);
        assert_eq!(hit.steam_type, Some(AppType::Application));
        assert_eq!(
            classify(&procs[1], &none, &none, &config, &steam)
                .unwrap()
                .steam_type,
            Some(AppType::Tool)
        );
        // switched off for all
        assert_eq!(
            found("steam_non_games = false"),
            ["1942280", "250820", "431960", "77"]
        );
        // a game profile makes one a game again, or keeps it out on its own account
        assert_eq!(found("[games.431960]"), ["1942280", "431960", "77"]);
        let own = Config::parse("[games.431960]\nignore = true").unwrap();
        let hit = classify(&procs[0], &none, &none, &own, &steam).unwrap();
        assert!(hit.ignored);
        assert_eq!(hit.steam_type, None);
        // the same process of another user, without a Steam directory, is a game
        let mut other = reaper(5, "431960");
        other.uid = 1001;
        assert!(
            !classify(&other, &none, &none, &config, &steam)
                .unwrap()
                .ignored
        );
    }

    #[test]
    fn start_time_is_field_22_whatever_the_program_is_called() {
        let rest = "S 1 77 77 0 -1 4194304 100 0 0 0 5 3 0 0 20 0 1 0 123456 1000000 200 1844";
        assert_eq!(parse_start_time(&format!("77 (game) {rest}")), Some(123456));
        // a name with spaces and parentheses must not shift the fields
        assert_eq!(
            parse_start_time(&format!("77 (Web Content) {rest}")),
            Some(123456)
        );
        assert_eq!(
            parse_start_time(&format!("77 (a) R 1 2 (b) {rest}")),
            Some(123456)
        );
        assert_eq!(parse_start_time("77 (cut short) S 1 77"), None);
        assert_eq!(parse_start_time(""), None);

        // and the real thing: this test process has a start time
        let own = start_time(Path::new("/proc"), std::process::id());
        assert!(own.is_some_and(|ticks| ticks > 0), "{own:?}");
        assert_eq!(start_time(Path::new("/proc"), u32::MAX - 7), None);
    }
}
