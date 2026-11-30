//! Tests of the templates: that the lists of programs that are no games stay tidy (sorted,
//! no name twice, every pattern anchored), that they cover what they promise, and that no
//! game is taken for a helper.

use std::collections::BTreeMap;

use regex::Regex;

use crate::config::Config;
use crate::scanner;

fn wine() -> Config {
    Config::parse(&crate::template_text(Some("wine")).unwrap()).unwrap()
}

/// What the configuration makes of one process: "game <key>", "ignored by <rule>", "nothing".
fn verdict(config: &Config, argv: &[&str]) -> String {
    let proc = scanner::Proc {
        pid: 1,
        uid: 1000,
        argv: argv.iter().map(|part| part.to_string()).collect(),
    };
    let steam = crate::steamapps::SteamApps::none();
    match scanner::classify(
        &proc,
        &config.process_names(),
        &config.steam_ids(),
        config,
        &steam,
    ) {
        None => "nothing".to_string(),
        Some(hit) if hit.ignored => {
            format!(
                "ignored by {}",
                crate::ignored_by(config, &hit.key, hit.regex)
            )
        }
        Some(hit) => format!("game {}", hit.key),
    }
}

/// The lists of program names in the wine template.
const LISTS: [&str; 2] = ["wine-system", "wine-launchers"];

/// Every entry of a list that is not a plain name. A new one needs a line here, and with it a
/// thought about what else it could match: `(list, entry, what it is for)`.
const FAMILIES: [(&str, &str, &str); 15] = [
    (
        "wine-system",
        ".*crash_?(handler|pad|report|reporter|sender).*",
        "UnityCrashHandler64, CrashReportClient, crashpad_handler, EACrashReporter, \
         CrashSender1403 (Foundation), CrashSender (BeamNG.drive)",
    ),
    (
        "wine-system",
        ".*errorreporter(64)?",
        "REDEngineErrorReporter, steamerrorreporter, EA's ErrorReporter",
    ),
    (
        "wine-system",
        ".*installer",
        "UbisoftConnectInstaller, EAappInstaller",
    ),
    (
        "wine-system",
        ".*redist.*",
        "VC_redist.x64, vcredist_x86, UE3Redist",
    ),
    (
        "wine-system",
        ".*setup(_x64|_x86|64|32)?",
        "Battle.net-Setup, GalaxySetup, DXSETUP, UEPrereqSetup_x64",
    ),
    (
        "wine-system",
        ".*uninstall.*",
        "Blizzard Uninstaller, EAUninstall",
    ),
    (
        "wine-system",
        "dotnet-runtime-.*",
        "dotnet-runtime-8.0.12-win-x64, the .NET runtime installers Winetricks downloads",
    ),
    ("wine-system", "dotnetfx.*", "dotnetfx35 and its setups"),
    (
        "wine-system",
        r"msxml\d.*",
        "msxml6-kb2957482-enu-amd64, the MSXML installers Winetricks downloads",
    ),
    (
        "wine-system",
        r"ndp\d.*",
        "ndp48-x86-x64-allos-enu, the .NET Framework installers Winetricks downloads",
    ),
    (
        "wine-system",
        "physx_.*_systemsoftware",
        "PhysX_9.23.1019_SystemSoftware, the PhysX installer Winetricks downloads",
    ),
    (
        "wine-system",
        r"unins\d*",
        "unins000, the uninstaller of Inno Setup",
    ),
    (
        "wine-system",
        "windowsdesktop-runtime-.*",
        "windowsdesktop-runtime-8.0.12-win-x64, the .NET desktop runtime installers of Winetricks",
    ),
    (
        "wine-launchers",
        "eosoverlayrenderer.*",
        "EOSOverlayRenderer-Win64-Shipping",
    ),
    (
        "wine-launchers",
        "wargaming_game_center_install.*",
        "the installer, whose name ends in a region and sometimes a random tag",
    ),
];

struct Entry {
    list: String,
    section: String,
    text: String,
}

impl Entry {
    /// The program name without `.exe` when the entry is a plain name: lower-case letters,
    /// digits, `_`, `-`, an escaped space, an escaped dot.
    fn name(&self) -> Option<String> {
        let mut name = String::new();
        let mut chars = self.text.chars();
        while let Some(c) = chars.next() {
            match c {
                'a'..='z' | '0'..='9' | '_' | '-' => name.push(c),
                '\\' => match chars.next() {
                    Some(escaped @ (' ' | '.')) => name.push(escaped),
                    _ => return None,
                },
                _ => return None,
            }
        }
        (!name.is_empty()).then_some(name)
    }

    /// What the entries of a section are sorted by.
    fn key(&self) -> String {
        self.name().unwrap_or_else(|| self.text.clone())
    }

    fn place(&self) -> String {
        format!("{}, section \"{}\"", self.list, self.section)
    }
}

/// Splits at every `|` that is not inside parentheses.
fn alternatives(line: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0;
    for c in line.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().unwrap().push(c);
    }
    parts.iter().map(|part| part.trim().to_string()).collect()
}

/// The entries of one list as the template writes it, and what is wrong with its form.
fn entries(list: &str, pattern: &str, problems: &mut Vec<String>) -> Vec<Entry> {
    const OPEN: &str = "(?x) ^(\n";
    const CLOSE: &str = "\n)\\.exe$";
    let Some(body) = pattern
        .strip_prefix(OPEN)
        .and_then(|rest| rest.strip_suffix(CLOSE))
    else {
        problems.push(format!(
            "{list}: the pattern is not anchored: it must begin with `(?x) ^(` and end with \
             `)\\.exe$`, each on a line of its own"
        ));
        return Vec::new();
    };

    let mut found = Vec::new();
    let mut section = String::new();
    let mut after_comment = false;
    let mut first = true;
    for line in body.lines().map(str::trim) {
        if let Some(comment) = line.strip_prefix('#') {
            // the first line of a comment names the section, further lines continue it
            if !after_comment {
                section = comment.trim().to_string();
            }
            after_comment = true;
            continue;
        }
        after_comment = false;
        let line = line.split(" #").next().unwrap_or(line).trim();
        if line.is_empty() {
            problems.push(format!("{list}, section \"{section}\": an empty line"));
            continue;
        }
        let rest = match (first, line.strip_prefix('|')) {
            (true, None) => line,
            (false, Some(rest)) => rest,
            (true, Some(rest)) => {
                problems.push(format!("{list}: the first line must not begin with `|`"));
                rest
            }
            (false, None) => {
                problems.push(format!(
                    "{list}, section \"{section}\": the line `{line}` must begin with `|`"
                ));
                line
            }
        };
        first = false;
        for text in alternatives(rest) {
            if text.is_empty() {
                problems.push(format!(
                    "{list}, section \"{section}\": an empty entry in `{line}` (it would \
                     match a program called `.exe`)"
                ));
                continue;
            }
            found.push(Entry {
                list: list.to_string(),
                section: section.clone(),
                text,
            });
        }
    }
    found
}

/// Everything that is wrong with the lists `(name, pattern)`; empty when they are tidy.
fn review(lists: &[(&str, &str)], families: &[(&str, &str, &str)]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut all = Vec::new();
    for (list, pattern) in lists {
        all.extend(entries(list, pattern, &mut problems));
    }

    // every entry is a plain name or a family that was looked at
    let mut matchers = Vec::new();
    for entry in &all {
        if entry.name().is_some() {
            continue;
        }
        let known = families
            .iter()
            .any(|(list, text, _)| *list == entry.list && *text == entry.text);
        if !known {
            problems.push(format!(
                "{}: `{}` is neither a plain name (lower case, space as `\\ `, dot as `\\.`) \
                 nor one of the families the test knows; a new wildcard needs a line in \
                 FAMILIES",
                entry.place(),
                entry.text
            ));
            continue;
        }
        match Regex::new(&format!("^(?:{})$", entry.text)) {
            Ok(matcher) => matchers.push((entry, matcher)),
            Err(error) => problems.push(format!("{}: `{}`: {error}", entry.place(), entry.text)),
        }
    }
    for (list, text, _) in families {
        if !all
            .iter()
            .any(|entry| entry.list == *list && entry.text == *text)
        {
            problems.push(format!(
                "FAMILIES names `{text}` in {list}, but the list no longer has it"
            ));
        }
    }

    // sorted within a section
    for pair in all.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        if before.list == after.list
            && before.section == after.section
            && before.key() > after.key()
        {
            problems.push(format!(
                "{}: `{}` must come after `{}`",
                before.place(),
                before.text,
                after.text
            ));
        }
    }

    // no name twice, and none that a family covers anyway
    let mut seen: BTreeMap<String, &Entry> = BTreeMap::new();
    for entry in &all {
        let Some(name) = entry.name() else { continue };
        if let Some(earlier) = seen.get(&name) {
            problems.push(format!(
                "`{}` is listed twice: in {} and in {}",
                entry.text,
                earlier.place(),
                entry.place()
            ));
        }
        seen.insert(name.clone(), entry);
        for (family, matcher) in &matchers {
            if matcher.is_match(&name) {
                problems.push(format!(
                    "{}: `{}` is already covered by `{}` in {}",
                    entry.place(),
                    entry.text,
                    family.text,
                    family.list
                ));
            }
        }
    }
    problems
}

#[test]
fn the_lists_of_the_wine_template_are_anchored_sorted_and_name_nothing_twice() {
    let config = wine();
    let lists: Vec<(&str, &str)> = LISTS
        .iter()
        .map(|list| {
            let profile = config
                .regex
                .in_order()
                .find(|profile| profile.name == *list)
                .unwrap_or_else(|| panic!("the template has no {list}"));
            assert!(profile.ignore, "{list} must take programs out");
            (*list, profile.pattern.as_str())
        })
        .collect();
    let problems = review(&lists, &FAMILIES);
    assert!(
        problems.is_empty(),
        "the lists in src/templates/wine.toml need tidying:\n  {}",
        problems.join("\n  ")
    );
}

#[test]
fn the_review_reports_what_is_wrong_with_a_list() {
    let families = [("a", "setup.*", "installers")];
    let report = |pattern: &str| review(&[("a", pattern)], &families).join("\n");

    let tidy = "(?x) ^(\n  # One\n    alpha | beta\\ two\n  # Two\n  | setup.*\n)\\.exe$";
    assert_eq!(report(tidy), "");

    // not anchored at the start or at the end
    for loose in [
        "(?x) (\n    alpha\n  | setup.*\n)\\.exe$",
        "(?x) ^(\n    alpha\n  | setup.*\n)\\.exe",
        "(?x) ^(\n    alpha\n  | setup.*\n)",
    ] {
        assert!(report(loose).contains("is not anchored"), "{loose}");
    }
    // a name twice, also across sections
    let twice = "(?x) ^(\n  # One\n    alpha | beta\n  # Two\n  | alpha | setup.*\n)\\.exe$";
    assert!(
        report(twice)
            .contains("`alpha` is listed twice: in a, section \"One\" and in a, section \"Two\""),
        "{}",
        report(twice)
    );
    // out of order
    let unsorted = "(?x) ^(\n    beta | alpha | setup.*\n)\\.exe$";
    assert!(
        report(unsorted).contains("`beta` must come after `alpha`"),
        "{}",
        report(unsorted)
    );
    // a wildcard nobody looked at, a dot that matches any character, a capital letter, a
    // space that verbose mode drops
    for (entry, shown) in [
        (".*launcher", ".*launcher"),
        ("battle.net", "battle.net"),
        ("Alpha", "Alpha"),
        ("beta two", "beta two"),
    ] {
        let pattern = format!("(?x) ^(\n    {entry}\n  | setup.*\n)\\.exe$");
        assert!(
            report(&pattern).contains(&format!("`{shown}` is neither a plain name")),
            "{}",
            report(&pattern)
        );
    }
    // a name a family covers anyway
    let covered = "(?x) ^(\n    alpha | setup.*\n  | setupwizard\n)\\.exe$";
    assert!(
        report(covered).contains("`setupwizard` is already covered by `setup.*`"),
        "{}",
        report(covered)
    );
    // an entry that would match the empty name, and a line without its `|`
    let empty = "(?x) ^(\n    alpha | | beta\n  | setup.*\n)\\.exe$";
    assert!(
        report(empty).contains("an empty entry"),
        "{}",
        report(empty)
    );
    let bare = "(?x) ^(\n    alpha\n    beta | setup.*\n)\\.exe$";
    assert!(
        report(bare).contains("must begin with `|`"),
        "{}",
        report(bare)
    );
    // a family the list no longer has
    let gone = "(?x) ^(\n    alpha\n)\\.exe$";
    assert!(
        report(gone).contains("no longer has it"),
        "{}",
        report(gone)
    );
}

/// Asserts that the wine template takes every one of `programs` out through `rule`.
fn assert_ignored(config: &Config, rule: &str, programs: &[&str]) {
    for program in programs {
        assert_eq!(
            verdict(config, &[program]),
            format!("ignored by regex \"{rule}\""),
            "{program}"
        );
    }
}

#[test]
fn battle_net_and_ubisoft_connect_are_no_games() {
    let config = wine();
    // every program of a Battle.net installation (Program Files (x86)\Battle.net and
    // ProgramData\Battle.net of a Faugus prefix, November 2026)
    assert_ignored(
        &config,
        "wine-launchers",
        &[
            r"C:\Program Files (x86)\Battle.net\Battle.net.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net Launcher.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\Battle.net Helper.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\BlizzardBrowser.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\BlizzardError.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\battlenet.overlay.runtime.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\GameSessionMonitor.exe",
            r"C:\ProgramData\Battle.net\Agent\Agent.exe",
            r"C:\ProgramData\Battle.net\Agent\Agent.9124\Agent.exe",
            r"C:\ProgramData\Battle.net\Agent\Agent.9124\AgentHelper.exe",
            "Agent.exe",
        ],
    );
    assert_ignored(
        &config,
        "wine-system",
        &[
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\Blizzard Uninstaller.exe",
            r"Z:\home\u\Downloads\Battle.net-Setup.exe",
        ],
    );
    // what lies beside the games in their folders: the starters in the top folder and the
    // helpers under Support and UTILS (the games are Wow.exe and HeroesOfTheStorm_x64.exe)
    assert_ignored(
        &config,
        "wine-launchers",
        &[
            r"C:\Program Files (x86)\World of Warcraft\World of Warcraft Launcher.exe",
            r"C:\Program Files (x86)\World of Warcraft\_retail_\UTILS\WowVoiceProxy.exe",
            r"C:\Program Files (x86)\World of Warcraft\_retail_\UTILS\BlizzardBrowser.exe",
            r"C:\Program Files (x86)\World of Warcraft\_retail_\BlizzardError.exe",
            r"C:\Program Files (x86)\Heroes of the Storm\Heroes of the Storm.exe",
            r"C:\Program Files (x86)\Heroes of the Storm\Support64\HeroesSwitcher_x64.exe",
            r"C:\Program Files (x86)\Heroes of the Storm\Support\HeroesWeb.exe",
        ],
    );
    // Ubisoft Connect, under its present and its former names
    assert_ignored(
        &config,
        "wine-launchers",
        &[
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\upc.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UplayWebCore.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftGameLauncher.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftGameLauncher64.exe",
        ],
    );
    assert_ignored(
        &config,
        "wine-system",
        &[r"Z:\home\u\Downloads\UbisoftConnectInstaller.exe"],
    );
    // the games they start are games
    for (program, game) in [
        (
            r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe",
            "wow.exe",
        ),
        (
            r"C:\Program Files (x86)\Heroes of the Storm\Versions\Base98785\HeroesOfTheStorm_x64.exe",
            "heroesofthestorm_x64.exe",
        ),
        (
            r"C:\Program Files (x86)\Diablo IV\Diablo IV.exe",
            "diablo iv.exe",
        ),
        (
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games\Anno 1800\Bin\Win64\Anno1800.exe",
            "anno1800.exe",
        ),
        (
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games\Assassin's Creed Valhalla\ACValhalla.exe",
            "acvalhalla.exe",
        ),
    ] {
        assert_eq!(verdict(&config, &[program]), format!("game {game}"));
    }
}

#[test]
fn the_launchers_faugus_installs_are_no_games() {
    let config = wine();
    // where Faugus Launcher puts its eight launchers (LAUNCHER_EXE_PATHS in faugus/launcher.py)
    let launchers = [
        (
            r"C:\users\steamuser\AppData\Local\Amazon Games\App\Amazon Games.exe",
            "wine-launchers",
        ),
        (
            r"C:\Program Files (x86)\Battle.net\Battle.net.exe",
            "wine-launchers",
        ),
        (
            r"C:\Program Files\Electronic Arts\EA Desktop\EA Desktop\EALauncher.exe",
            "wine-launchers",
        ),
        (
            r"C:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
            "wine-launchers",
        ),
        (
            r"C:\Program Files\GOG Galaxy\GalaxyClient.exe",
            "wine-launchers",
        ),
        (
            r"C:\Program Files\Rockstar Games\Launcher\Launcher.exe",
            "wine-launcher-dirs",
        ),
        (
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe",
            "wine-launchers",
        ),
        (
            r"C:\ProgramData\Wargaming.net\GameCenter\wgc.exe",
            "wine-launchers",
        ),
    ];
    for (program, rule) in launchers {
        assert_ignored(&config, rule, &[program]);
        // the same program under the path Linux knows it by
        let linux = format!(
            "/home/u/Faugus/prefix/drive_c{}",
            program[2..].replace('\\', "/")
        );
        assert_ignored(&config, rule, &[&linux]);
    }
    // the installers it downloads for them
    assert_ignored(
        &config,
        "wine-system",
        &[
            "AmazonGamesSetup.exe",
            "Battle.net-Setup.exe",
            "EAappInstaller.exe",
            "GalaxySetup.exe",
            "UbisoftConnectInstaller.exe",
        ],
    );
    assert_ignored(
        &config,
        "wine-launchers",
        &[
            "Rockstar-Games-Launcher.exe",
            "Wargaming_Game_Center_Install_NA.exe",
            "wargaming_game_center_install_na_dgp3m1ci2u7l.exe",
        ],
    );
}

#[test]
fn a_launcher_told_by_its_folder_leaves_other_programs_of_that_name_alone() {
    let config = wine();
    let rockstar = "ignored by regex \"wine-launcher-dirs\"";
    // the forms a command line takes under Wine: the bare path, with arguments, quoted,
    // and everything in the first argument
    for argv in [
        vec![r"C:\Program Files\Rockstar Games\Launcher\Launcher.exe"],
        vec![
            r"C:\Program Files\Rockstar Games\Launcher\Launcher.exe",
            "-minimized",
        ],
        vec![r#""C:\Program Files\Rockstar Games\Launcher\Launcher.exe" -minimized"#],
        vec![r"C:\Program Files\Rockstar Games\Launcher\Launcher.exe -minimized"],
        // installed in the root of a drive
        vec![r"D:\Rockstar Games\Launcher\Launcher.exe"],
    ] {
        assert_eq!(verdict(&config, &argv), rockstar, "{argv:?}");
    }
    // a game that calls its program Launcher.exe is a game
    assert_eq!(
        verdict(&config, &[r"C:\Games\STEINS;GATE ELITE\LAUNCHER.exe"]),
        "game launcher.exe"
    );
    // so are the games the Rockstar launcher starts, also from its own folder
    assert_eq!(
        verdict(
            &config,
            &[r"C:\Program Files\Rockstar Games\Grand Theft Auto V\GTA5.exe"]
        ),
        "game gta5.exe"
    );
    assert_eq!(
        verdict(
            &config,
            &[r"C:\Program Files\Rockstar Games\Launcher\LauncherGame.exe"]
        ),
        "game launchergame.exe"
    );
    // and a game that is handed the launcher's folder, but not its program
    assert_eq!(
        verdict(
            &config,
            &[
                r"C:\Program Files\Rockstar Games\Red Dead Redemption 2\RDR2.exe",
                r"-launcherdir=C:\Program Files\Rockstar Games\Launcher",
            ]
        ),
        "game rdr2.exe"
    );
    // the launcher's own helpers are in the list of names
    assert_ignored(
        &config,
        "wine-launchers",
        &[
            r"C:\Program Files\Rockstar Games\Launcher\RockstarService.exe",
            r"C:\Program Files\Rockstar Games\Social Club\SocialClubHelper.exe",
            r"C:\Program Files\Rockstar Games\Launcher\LauncherPatcher.exe",
        ],
    );
}

#[test]
fn what_other_projects_keep_out_is_kept_out() {
    let config = wine();
    // the Windows programs that MangoHud (src/blacklist.cpp), falcond (system.conf of its
    // profiles) and Lutris (SYSTEM_PROCESSES, core_processes) do not treat as games
    let known = [
        "Agent.exe",
        "Amazon Games UI.exe",
        "Battle.net.exe",
        "BethesdaNetLauncher.exe",
        "cmd.exe",
        "conhost.exe",
        "crashpad_handler.exe",
        "CrashReportClient.exe",
        "CypressLauncher.exe",
        "d3ddriverquery64.exe",
        "EACefSubProcess.exe",
        "EADesktop.exe",
        "EALauncher.exe",
        "EALaunchHelper.exe",
        "EpicGamesLauncher.exe",
        "EpicWebHelper.exe",
        "explorer.exe",
        "ffxivlauncher.exe",
        "ffxivlauncher64.exe",
        "FrostyModManager.exe",
        "GalaxyClient.exe",
        "GardenGate_Launcher.exe",
        "iexplore.exe",
        "IGOProxy.exe",
        "IGOProxy64.exe",
        "InsurgencyEAC.exe",
        "iscriptevaluator.exe",
        "KanvasLauncher.exe",
        "LanSlayer_Launcher.exe",
        "LeagueClient.exe",
        "LeagueClientUxRender.exe",
        "MarneLauncher.exe",
        "MarvelRivals_Launcher.exe",
        "mscorsvw.exe",
        "Origin.exe",
        "OriginThinSetupInternal.exe",
        "plugplay.exe",
        "plutonium.exe",
        "plutonium-launcher-win32.exe",
        "REDEngineErrorReporter.exe",
        "REDlauncher.exe",
        "REDprelauncher.exe",
        "regsvr32.exe",
        "rpcss.exe",
        "RSI Launcher.exe",
        "rundll32.exe",
        "services.exe",
        "SocialClubHelper.exe",
        "StarCitizen_Launcher.exe",
        "start.exe",
        "Steam.exe",
        "SteamService.exe",
        "steamwebhelper.exe",
        "svchost.exe",
        "tabtip.exe",
        "UnityCrashHandler64.exe",
        "UplayWebCore.exe",
        "VC_redist.x64.exe",
        "VC_redist.x86.exe",
        "wineboot.exe",
        "winedbg.exe",
        "winedevice.exe",
        "winemenubuilder.exe",
        "xalia.exe",
    ];
    for program in known {
        let verdict = verdict(&config, &[program]);
        assert!(
            verdict == "ignored by regex \"wine-system\""
                || verdict == "ignored by regex \"wine-launchers\"",
            "{program}: {verdict}"
        );
    }
}

#[test]
fn no_known_game_is_taken_for_a_helper() {
    let config = wine();
    // programs of real games, picked because their names begin like, end like or contain
    // something the lists name
    let games = [
        "Agent Awesome.exe",
        "AgentA.exe",
        "Anno1800.exe",
        "Arcade.exe",
        "ArcaniA.exe",
        "Arcanum.exe",
        "BattleBit.exe",
        "Battlefront.exe",
        "BattleTech.exe",
        "bg3.exe",
        "ClockTower.exe",
        "Control_DX11.exe",
        "Control_DX12.exe",
        "ControlCraft2.exe",
        "CrashBandicoot4.exe",
        "CrashBandicootNSaneTrilogy.exe",
        "Crashlands.exe",
        "DBXV2.exe",
        "Destiny2.exe",
        "Diablo IV.exe",
        "eldenring.exe",
        "Epic Battle Fantasy 5.exe",
        "ffxiv_dx11.exe",
        "Find 100 Ducks and Blast Them!.exe",
        "Finding Paradise.exe",
        "Galaxy.exe",
        "Galaxy Life.exe",
        "GenshinImpact.exe",
        "GTA5.exe",
        "Gw2-64.exe",
        "Hearthstone.exe",
        "HeroesOfTheStorm_x64.exe",
        "LAUNCHER.exe",
        "Launcher64.exe",
        "LauncherHost.exe",
        "net.attack().exe",
        "Overwatch.exe",
        "Palworld-Win64-Shipping.exe",
        "PathOfExile.exe",
        "r5apex.exe",
        "RDR2.exe",
        "Red.exe",
        "Redfall.exe",
        "Redout2-Win64-Shipping.exe",
        "RocketLeague.exe",
        "SC26.exe",
        "StarCitizen.exe",
        "Starfield.exe",
        "Start_Vulkan.exe",
        "Starter.exe",
        "Startup.exe",
        "StartupCompany.exe",
        "SteamGame.exe",
        "SteamWorldDig.exe",
        "TheDivision2.exe",
        "TS4_x64.exe",
        "Viewfinder.exe",
        "witcher3.exe",
        "WorldOfTanks.exe",
        "Wow.exe",
    ];
    for game in games {
        let program = format!(r"C:\Games\{game}");
        assert_eq!(
            verdict(&config, &[&program]),
            format!("game {}", game.to_lowercase()),
            "{game}"
        );
    }
    // two names the lists do take although a game uses them: start.exe and control.exe are
    // programs of Wine, and they are the starters of Dragon Ball Xenoverse 2 and of Control.
    // The games themselves run as DBXV2.exe and Control_DX12.exe, which are games (above).
    assert_ignored(
        &config,
        "wine-system",
        &[
            r"C:\Games\DB Xenoverse 2\START.exe",
            r"C:\Games\Control\Control.exe",
        ],
    );
    // whoever needs one of them as a game says so with an empty game profile
    let mine = format!(
        "{}\n[games.\"control.exe\"]\n",
        crate::template_text(Some("wine")).unwrap()
    );
    let mine = Config::parse(&mine).unwrap();
    assert_eq!(
        verdict(&mine, &[r"C:\Games\Control\Control.exe"]),
        "game control.exe"
    );
}

#[test]
fn the_programs_of_a_steam_game_are_ignored_wherever_the_library_lies() {
    let config = wine();
    for program in [
        // a library in a folder, as Proton shows it
        r"Z:\home\u\.local\share\Steam\steamapps\common\Game\Game.exe",
        r"Z:\mnt\games\SteamLibrary\steamapps\common\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
        // a library in the root of a drive: Oaken Tower (Steam 3400960), November 2026
        r"S:\steamapps\common\Oaken Tower\oakenTower.exe",
        // the drive letter in either case
        r"s:\steamapps\common\Oaken Tower\oakenTower.exe",
        r"c:\Program Files (x86)\Steam\steamapps\common\Game\Game.exe",
    ] {
        assert_eq!(
            verdict(&config, &[program]),
            "ignored by regex \"wine-steam\"",
            "{program}"
        );
    }
    // a folder that only ends like a library is none, and a path without a drive neither
    for program in [
        r"S:\mysteamapps\common\Game\Game.exe",
        r"\steamapps\common\Game\Game.exe",
    ] {
        assert_eq!(verdict(&config, &[program]), "game game.exe", "{program}");
    }
}

#[test]
fn redistributables_anti_cheat_helpers_and_crash_reporters_are_no_games() {
    let config = wine();
    // the installers Winetricks (src/winetricks) downloads for the runtimes games ask for
    assert_ignored(
        &config,
        "wine-system",
        &[
            "dotnet-runtime-8.0.12-win-x64.exe",
            "dotnetfx35.exe",
            "dotnetfx45_full_x86_x64.exe",
            "gfwlivesetupmin.exe",
            "msedgewebview2.exe",
            "MicrosoftEdgeWebview2Setup.exe",
            "msxml6-kb2957482-enu-amd64.exe",
            "ndp48-x86-x64-allos-enu.exe",
            "ndp1.1sp1-kb867460-x86.exe",
            "oalinst.exe",
            "PhysX_9.23.1019_SystemSoftware.exe",
            "vcredist_x64.exe",
            "VC_redist.x86.exe",
            "windowsdesktop-runtime-9.0.7-win-x86.exe",
            "directx_Jun2010_redist.exe",
        ],
    );
    // what lies in the folders of installed games on a real machine
    assert_ignored(
        &config,
        "wine-system",
        &[
            r"C:\Games\Foundation\CrashSender1403.exe",
            r"C:\Games\BeamNG.drive\Bin64\CrashSender.exe",
            r"C:\Games\BeamNG.drive\Bin64\vc_redist.x64.exe",
            r"C:\Games\WoT HEAT\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe",
            r"C:\Games\WoT HEAT\start_protected_game.exe",
            r"C:\Games\Among Us\UnityCrashHandler64.exe",
            r"C:\Games\Among Us\crashpad_handler.exe",
            r"C:\Games\Foo\_CommonRedist\DirectX\Jun2010\DXSETUP.exe",
            r"C:\Games\Foo\Engine\Extras\Redist\en-us\UEPrereqSetup_x64.exe",
        ],
    );
    // BattlEye and EasyAntiCheat start many games through a program of the game's own name
    // (DayZ_BE.exe, 7DaysToDie_EAC.exe); those stay games, the lists name no such family
    for (program, game) in [
        ("DayZ_BE.exe", "dayz_be.exe"),
        ("EscapeFromTarkov_BE.exe", "escapefromtarkov_be.exe"),
        ("7DaysToDie_EAC.exe", "7daystodie_eac.exe"),
        ("NavalActionCrashSender.exe", ""),
    ] {
        let verdict = verdict(&config, &[program]);
        if game.is_empty() {
            // a crash sender is taken out although a list of games names it as one
            assert_eq!(verdict, "ignored by regex \"wine-system\"", "{program}");
        } else {
            assert_eq!(verdict, format!("game {game}"), "{program}");
        }
    }
    // `dotnet.exe` runs .NET programs, games among them: not on the list
    assert_eq!(verdict(&config, &["dotnet.exe"]), "game dotnet.exe");
}
