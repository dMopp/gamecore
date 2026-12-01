//! Property tests: what must hold for every configuration and every process, not only for the
//! examples in the unit tests.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use proptest::prelude::*;

use crate::config::{
    Config, CpuWeight, IoPriority, Nice, PowerProfile, ScxMode, ScxScheduler, X3dMode,
};
use crate::profile::{self, Layer, Origin, RegexProfile, RegexProfiles, Target};
use crate::scanner::{self, Proc};
use crate::steamapps;

// ---------------------------------------------------------------------------------------------
// generators

fn x3d_mode() -> impl Strategy<Value = X3dMode> {
    prop_oneof![
        Just(X3dMode::Cache),
        Just(X3dMode::Frequency),
        Just(X3dMode::Keep)
    ]
}

fn power_profile() -> impl Strategy<Value = PowerProfile> {
    prop_oneof![
        Just(PowerProfile::Performance),
        Just(PowerProfile::Balanced),
        Just(PowerProfile::PowerSaver),
        Just(PowerProfile::Keep)
    ]
}

fn scx_scheduler() -> impl Strategy<Value = ScxScheduler> {
    prop_oneof![
        Just(ScxScheduler::Keep),
        Just(ScxScheduler::None),
        "[a-z0-9_-]{1,16}".prop_filter_map("a word of its own", |name| {
            ScxScheduler::try_from(name).ok()
        }),
    ]
}

fn nice() -> impl Strategy<Value = Nice> {
    prop_oneof![
        Just(Nice::Keep),
        (Nice::MIN..=Nice::MAX).prop_map(Nice::Value)
    ]
}

fn io_priority() -> impl Strategy<Value = IoPriority> {
    prop_oneof![
        Just("keep".to_string()),
        Just("idle".to_string()),
        (0u8..8).prop_map(|level| format!("realtime/{level}")),
        (0u8..8).prop_map(|level| format!("best-effort/{level}")),
    ]
    .prop_map(|text| IoPriority::try_from(text).expect("a valid I/O priority"))
}

/// A few free settings of both kinds, each with a value or "keep" (None).
fn free_settings() -> impl Strategy<Value = BTreeMap<String, Option<String>>> {
    let name = prop_oneof![
        Just("vm.compaction_proactiveness".to_string()),
        Just("kernel.sched_autogroup_enabled".to_string()),
        Just("/sys/kernel/mm/transparent_hugepage/enabled".to_string()),
    ];
    let value = proptest::option::of(prop_oneof![
        Just("0".to_string()),
        Just("1".to_string()),
        Just("madvise".to_string()),
    ]);
    let unit = proptest::option::of(prop_oneof![
        Just("frozen".to_string()),
        Just("stopped".to_string()),
    ]);
    (
        proptest::collection::btree_map(name, value, 0..3),
        proptest::collection::btree_map(Just("nix-daemon.service".to_string()), unit, 0..2),
    )
        .prop_map(|(mut files, units)| {
            files.extend(units);
            files
        })
}

fn layer() -> impl Strategy<Value = Layer> {
    (
        proptest::option::of(x3d_mode()),
        proptest::option::of(any::<bool>()),
        proptest::option::of(power_profile()),
        proptest::option::of(scx_scheduler()),
        proptest::option::of(proptest::sample::select(ScxMode::ALL.to_vec())),
        proptest::option::of(any::<bool>()),
        proptest::option::of(nice()),
        proptest::option::of(prop_oneof![
            Just(CpuWeight::Keep),
            (CpuWeight::MIN..=CpuWeight::MAX).prop_map(CpuWeight::Value)
        ]),
        proptest::option::of(io_priority()),
        proptest::option::of(".{0,12}"),
        proptest::option::of(".{0,12}"),
        free_settings(),
    )
        .prop_map(
            |(
                x3d_mode,
                disable_split_lock,
                power_profile,
                scx_scheduler,
                scx_mode,
                inhibit_idle,
                nice,
                cpu_weight,
                io_priority,
                start,
                stop,
                free,
            )| {
                // a table that names a scheduler does not set what the scheduler decides
                // itself (`Layer::sched_conflict`); from another table it may come
                let named = matches!(scx_scheduler, Some(ScxScheduler::Named(_)));
                let (x3d_mode, nice, cpu_weight, free) = if named {
                    let free = free
                        .into_iter()
                        .filter(|(name, value)| value.is_none() || !crate::schedlock::free(name))
                        .collect();
                    (None, None, None, free)
                } else {
                    (x3d_mode, nice, cpu_weight, free)
                };
                Layer {
                    x3d_mode,
                    disable_split_lock,
                    power_profile,
                    scx_scheduler,
                    scx_mode,
                    inhibit_idle,
                    nice,
                    cpu_weight,
                    io_priority,
                    // only a game's own profile may set it; the unit tests cover it
                    pin_cores: None,
                    start,
                    stop,
                    free,
                }
            },
        )
}

/// Layers, weakest first, each under an origin of its own.
fn layers() -> impl Strategy<Value = Vec<(Origin, Layer)>> {
    proptest::collection::vec(layer(), 0..6).prop_map(|layers| {
        layers
            .into_iter()
            .enumerate()
            .map(|(index, layer)| {
                let origin = Origin::Regex {
                    name: format!("layer-{index}"),
                };
                (origin, layer)
            })
            .collect()
    })
}

fn borrowed(layers: &[(Origin, Layer)]) -> Vec<(Origin, &Layer)> {
    layers
        .iter()
        .map(|(origin, layer)| (origin.clone(), layer))
        .collect()
}

/// The settings of a layer as the lines of a TOML table.
fn toml_lines(layer: &Layer) -> String {
    let mut lines = String::new();
    if let Some(mode) = layer.x3d_mode {
        let mode = mode.sysfs().unwrap_or("keep");
        lines.push_str(&format!("x3d_mode = \"{mode}\"\n"));
    }
    if let Some(value) = layer.disable_split_lock {
        lines.push_str(&format!("disable_split_lock = {value}\n"));
    }
    if let Some(value) = layer.power_profile {
        lines.push_str(&format!("power_profile = \"{}\"\n", value.key()));
    }
    if let Some(value) = &layer.scx_scheduler {
        lines.push_str(&format!("scx_scheduler = \"{}\"\n", value.key()));
    }
    if let Some(value) = layer.scx_mode {
        lines.push_str(&format!("scx_mode = \"{}\"\n", value.key()));
    }
    match layer.nice {
        Some(Nice::Value(nice)) => lines.push_str(&format!("nice = {nice}\n")),
        Some(Nice::Keep) => lines.push_str("nice = \"keep\"\n"),
        None => {}
    }
    match layer.cpu_weight {
        Some(CpuWeight::Value(weight)) => lines.push_str(&format!("cpu_weight = {weight}\n")),
        Some(CpuWeight::Keep) => lines.push_str("cpu_weight = \"keep\"\n"),
        None => {}
    }
    if let Some(value) = layer.io_priority {
        lines.push_str(&format!("io_priority = \"{}\"\n", value.key()));
    }
    if let Some(value) = &layer.start {
        lines.push_str(&format!("start = {}\n", toml_string(value)));
    }
    if let Some(value) = &layer.stop {
        lines.push_str(&format!("stop = {}\n", toml_string(value)));
    }
    if let Some(value) = layer.inhibit_idle {
        lines.push_str(&format!("inhibit_idle = {value}\n"));
    }
    for kind in crate::free::Kind::ALL {
        let table = kind.table();
        let entries: Vec<String> = layer
            .free
            .iter()
            .filter(|(name, _)| crate::free::Kind::of(name) == Some(kind))
            .map(|(name, value)| {
                let value = value.as_deref().unwrap_or("keep");
                format!("{} = {}", toml_string(name), toml_string(value))
            })
            .collect();
        if !entries.is_empty() {
            lines.push_str(&format!("{table} = {{ {} }}\n", entries.join(", ")));
        }
    }
    lines
}

/// Any text as a TOML string literal.
fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

/// A small pattern whose meaning the tests can work out without a regex engine.
#[derive(Debug, Clone)]
enum Simple {
    Contains(char),
    StartsWith(char),
    EndsWith(char),
    Anything,
}

impl Simple {
    fn pattern(&self) -> String {
        match self {
            Simple::Contains(c) => c.to_string(),
            Simple::StartsWith(c) => format!("^{c}"),
            Simple::EndsWith(c) => format!("{c}$"),
            Simple::Anything => "^".to_string(),
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Simple::Contains(c) => text.contains(*c),
            Simple::StartsWith(c) => text.starts_with(*c),
            Simple::EndsWith(c) => text.ends_with(*c),
            Simple::Anything => true,
        }
    }
}

fn letter() -> impl Strategy<Value = char> {
    prop_oneof![Just('a'), Just('b'), Just('c')]
}

fn simple() -> impl Strategy<Value = Simple> {
    prop_oneof![
        letter().prop_map(Simple::Contains),
        letter().prop_map(Simple::StartsWith),
        letter().prop_map(Simple::EndsWith),
        Just(Simple::Anything),
    ]
}

/// A rule as the model sees it: pattern, what it looks at, priority.
type Rule = (Simple, bool, i32);

fn rules() -> impl Strategy<Value = Vec<Rule>> {
    proptest::collection::vec((simple(), any::<bool>(), -2..=2i32), 0..8)
}

fn compile(rules: &[Rule]) -> RegexProfiles {
    let profiles = rules
        .iter()
        .enumerate()
        .map(|(index, (simple, cmdline, priority))| {
            let target = if *cmdline {
                Target::Cmdline
            } else {
                Target::Name
            };
            RegexProfile::new(
                format!("rule-{index}"),
                simple.pattern(),
                target,
                *priority,
                false,
                Layer::default(),
            )
            .unwrap()
        })
        .collect();
    RegexProfiles::new(profiles)
}

/// The rule that must win, worked out the slow and obvious way.
fn expected_winner(rules: &[Rule], name: &str, cmdline: &str) -> Option<usize> {
    let mut winner: Option<usize> = None;
    for (index, (simple, on_cmdline, priority)) in rules.iter().enumerate() {
        if !simple.matches(if *on_cmdline { cmdline } else { name }) {
            continue;
        }
        // strictly greater: among equal priorities the earlier rule stays
        if winner.is_none_or(|best| *priority > rules[best].2) {
            winner = Some(index);
        }
    }
    winner
}

fn word() -> impl Strategy<Value = String> {
    "[abcx]{0,5}"
}

/// Pieces a broken or hostile pattern is made of.
fn pattern_fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("(".to_string()),
        Just(")".to_string()),
        Just("[".to_string()),
        Just("]".to_string()),
        Just("{".to_string()),
        Just("}".to_string()),
        Just("*".to_string()),
        Just("+".to_string()),
        Just("?".to_string()),
        Just("|".to_string()),
        Just("^".to_string()),
        Just("$".to_string()),
        Just("\\".to_string()),
        Just(".".to_string()),
        Just("\\w".to_string()),
        Just("\\pL".to_string()),
        Just("\\b".to_string()),
        Just("(?x)".to_string()),
        Just("(?-i)".to_string()),
        Just("(?!".to_string()),
        Just("(?P<n>".to_string()),
        Just("\\1".to_string()),
        Just("{3,}".to_string()),
        Just("{999}".to_string()),
        Just("{99999}".to_string()),
        Just("(a*)*".to_string()),
        Just("[^\\x00-\\x{10FFFF}]".to_string()),
        Just("wow\\.exe".to_string()),
        Just("ä".to_string()),
        Just(" ".to_string()),
        Just("\n".to_string()),
        ".{0,3}",
    ]
}

fn pattern() -> impl Strategy<Value = String> {
    prop_oneof![
        ".{0,40}",
        proptest::collection::vec(pattern_fragment(), 0..12).prop_map(|parts| parts.concat()),
    ]
}

/// One line of something that looks like a GameCore configuration, right or wrong.
fn config_line() -> impl Strategy<Value = String> {
    let key = prop_oneof![
        Just("version"),
        Just("poll_interval"),
        Just("grace"),
        Just("min_uid"),
        Just("detect_steam"),
        Just("steam_non_games"),
        Just("name"),
        Just("pattern"),
        Just("target"),
        Just("priority"),
        Just("ignore"),
        Just("x3d_mode"),
        Just("disable_split_lock"),
        Just("performance"),
        Just("power_profile"),
        Just("start"),
        Just("stop"),
        Just("bogus"),
    ];
    let value = prop_oneof![
        Just("true".to_string()),
        Just("false".to_string()),
        Just("\"cache\"".to_string()),
        Just("\"cmdline\"".to_string()),
        Just("\"name\"".to_string()),
        Just("'\\.exe$'".to_string()),
        Just("'('".to_string()),
        Just("''".to_string()),
        Just("[]".to_string()),
        Just("{}".to_string()),
        Just("1979-05-27".to_string()),
        Just("nan".to_string()),
        Just("-inf".to_string()),
        Just("1e400".to_string()),
        any::<i64>().prop_map(|n| n.to_string()),
        any::<f64>().prop_map(|n| n.to_string()),
        ".{0,8}".prop_map(|text| toml_string(&text)),
        ".{0,8}",
    ];
    let header = prop_oneof![
        Just("[default]".to_string()),
        Just("[[regex]]".to_string()),
        Just("[regex]".to_string()),
        Just("[games]".to_string()),
        Just("[games.427520]".to_string()),
        Just("[games.\"wow.exe\"]".to_string()),
        Just("[[games]]".to_string()),
        Just("[default.x]".to_string()),
        ".{0,8}".prop_map(|text| format!("[games.{}]", toml_string(&text))),
        ".{0,8}".prop_map(|text| format!("[{text}]")),
    ];
    prop_oneof![
        3 => (key, value).prop_map(|(key, value)| format!("{key} = {value}")),
        1 => header,
        1 => Just(String::new()),
    ]
}

fn argv() -> impl Strategy<Value = Vec<String>> {
    let argument = prop_oneof![
        ".{0,20}",
        Just(r"C:\Spiele\Schöne Grüße\ÄRGER.EXE".to_string()),
        Just("/usr/bin/wine64".to_string()),
        Just("SteamLaunch".to_string()),
        Just("AppId=427520".to_string()),
        Just(".exe".to_string()),
        Just("İ.EXE -x".to_string()),
    ];
    proptest::collection::vec(argument, 0..6)
}

// ---------------------------------------------------------------------------------------------
// overlaying

proptest! {
    /// Field by field, the strongest layer that sets a field decides it, and the origin says
    /// which layer that was. Nothing else has a say.
    #[test]
    fn every_field_comes_from_the_strongest_layer_that_sets_it(layers in layers()) {
        let resolved = profile::resolve("key", "name", false, &borrowed(&layers));
        let profile = &resolved.profile;
        let why = &resolved.why.fields;

        let strongest = |set: &dyn Fn(&Layer) -> bool| {
            layers.iter().rev().find(|(_, layer)| set(layer))
        };
        match strongest(&|l| l.x3d_mode.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.x3d_mode), layer.x3d_mode);
                prop_assert_eq!(&why.x3d_mode, origin);
            }
            None => {
                prop_assert_eq!(profile.x3d_mode, X3dMode::Cache);
                prop_assert_eq!(&why.x3d_mode, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.disable_split_lock.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.disable_split_lock), layer.disable_split_lock);
                prop_assert_eq!(&why.disable_split_lock, origin);
            }
            None => {
                prop_assert!(profile.disable_split_lock);
                prop_assert_eq!(&why.disable_split_lock, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.power_profile.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.power_profile), layer.power_profile);
                prop_assert_eq!(&why.power_profile, origin);
            }
            None => {
                prop_assert_eq!(profile.power_profile, PowerProfile::Performance);
                prop_assert_eq!(&why.power_profile, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.nice.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.nice), layer.nice);
                prop_assert_eq!(&why.nice, origin);
            }
            None => {
                prop_assert_eq!(profile.nice, Nice::Keep);
                prop_assert_eq!(&why.nice, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.cpu_weight.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.cpu_weight), layer.cpu_weight);
                prop_assert_eq!(&why.cpu_weight, origin);
            }
            None => {
                prop_assert_eq!(profile.cpu_weight, CpuWeight::Keep);
                prop_assert_eq!(&why.cpu_weight, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.io_priority.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(profile.io_priority), layer.io_priority);
                prop_assert_eq!(&why.io_priority, origin);
            }
            None => {
                prop_assert_eq!(profile.io_priority, IoPriority::Keep);
                prop_assert_eq!(&why.io_priority, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.start.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(&profile.start), layer.start.as_ref());
                prop_assert_eq!(&why.start, origin);
            }
            None => {
                prop_assert_eq!(&profile.start, "");
                prop_assert_eq!(&why.start, &Origin::Builtin);
            }
        }
        match strongest(&|l| l.stop.is_some()) {
            Some((origin, layer)) => {
                prop_assert_eq!(Some(&profile.stop), layer.stop.as_ref());
                prop_assert_eq!(&why.stop, origin);
            }
            None => {
                prop_assert_eq!(&profile.stop, "");
                prop_assert_eq!(&why.stop, &Origin::Builtin);
            }
        }
        // every free setting is a field of its own; "keep" in the strongest layer leaves it out
        let names: BTreeSet<&String> = layers.iter().flat_map(|(_, l)| l.free.keys()).collect();
        for name in names {
            let (origin, layer) = strongest(&|l| l.free.contains_key(name)).unwrap();
            match &layer.free[name] {
                Some(value) => {
                    prop_assert_eq!(profile.free.get(name), Some(value));
                    prop_assert_eq!(why.free.get(name), Some(origin));
                }
                None => {
                    prop_assert_eq!(profile.free.get(name), None);
                    prop_assert_eq!(why.free.get(name), None);
                }
            }
        }
        prop_assert!(profile.free.keys().all(|name| layers.iter().any(|(_, l)| l.free.contains_key(name))));
        let origins: Vec<Origin> = layers.iter().map(|(origin, _)| origin.clone()).collect();
        prop_assert_eq!(&resolved.why.layers, &origins);
    }

    /// A layer on top changes exactly the fields it sets: value and origin of every other
    /// field stay what they were.
    #[test]
    fn a_layer_never_touches_a_field_it_does_not_set(layers in layers(), top in layer()) {
        let below = profile::resolve("key", "name", false, &borrowed(&layers));
        let game = Origin::Game { key: "key".to_string() };
        let mut all = layers.clone();
        all.push((game.clone(), top.clone()));
        let above = profile::resolve("key", "name", false, &borrowed(&all));

        let (b, a) = (&below.profile, &above.profile);
        let (bw, aw) = (&below.why.fields, &above.why.fields);
        match top.x3d_mode {
            Some(value) => prop_assert_eq!((a.x3d_mode, &aw.x3d_mode), (value, &game)),
            None => prop_assert_eq!((a.x3d_mode, &aw.x3d_mode), (b.x3d_mode, &bw.x3d_mode)),
        }
        match top.disable_split_lock {
            Some(value) => {
                prop_assert_eq!((a.disable_split_lock, &aw.disable_split_lock), (value, &game))
            }
            None => prop_assert_eq!(
                (a.disable_split_lock, &aw.disable_split_lock),
                (b.disable_split_lock, &bw.disable_split_lock)
            ),
        }
        match top.power_profile {
            Some(value) => prop_assert_eq!((a.power_profile, &aw.power_profile), (value, &game)),
            None => prop_assert_eq!(
                (a.power_profile, &aw.power_profile),
                (b.power_profile, &bw.power_profile)
            ),
        }
        match &top.start {
            Some(value) => prop_assert_eq!((&a.start, &aw.start), (value, &game)),
            None => prop_assert_eq!((&a.start, &aw.start), (&b.start, &bw.start)),
        }
        match &top.stop {
            Some(value) => prop_assert_eq!((&a.stop, &aw.stop), (value, &game)),
            None => prop_assert_eq!((&a.stop, &aw.stop), (&b.stop, &bw.stop)),
        }
        let names: BTreeSet<&String> = b.free.keys().chain(a.free.keys()).collect();
        for name in names {
            match top.free.get(name) {
                Some(Some(value)) => prop_assert_eq!(
                    (a.free.get(name), aw.free.get(name)),
                    (Some(value), Some(&game))
                ),
                Some(None) => prop_assert_eq!(a.free.get(name), None),
                None => prop_assert_eq!(
                    (a.free.get(name), aw.free.get(name)),
                    (b.free.get(name), bw.free.get(name))
                ),
            }
        }
    }

    /// Through the whole way, from the file to the profile: what a game profile sets always
    /// wins, whatever [default] and the regex profile say; what it leaves open comes from the
    /// regex profile, then from [default].
    #[test]
    fn a_game_profile_field_always_wins(
        general in layer(),
        rule in layer(),
        game in layer(),
        priority in -5..=5i32,
        listed in any::<bool>(),
    ) {
        let mut text = format!("[default]\n{}", toml_lines(&general));
        text.push_str(&format!(
            "[[regex]]\nname = \"rule\"\npattern = 'exe$'\npriority = {priority}\n{}",
            toml_lines(&rule)
        ));
        if listed {
            text.push_str(&format!("[games.\"Game.exe\"]\n{}", toml_lines(&game)));
        }
        let config = Config::parse(&text).unwrap();
        let regex = config.regex.winner("game.exe", &[]);
        prop_assert_eq!(regex, Some(0));
        let resolved = config.resolve("game.exe", regex);

        let rule_origin = Origin::Regex { name: "rule".to_string() };
        let game_origin = Origin::Game { key: "game.exe".to_string() };
        let mut stack = vec![(Origin::General, &general), (rule_origin, &rule)];
        if listed {
            stack.push((game_origin.clone(), &game));
        }
        let name = if listed { "Game.exe" } else { "game.exe" };
        prop_assert_eq!(&resolved, &profile::resolve("game.exe", name, false, &stack));

        if listed {
            let profile = &resolved.profile;
            if let Some(value) = game.x3d_mode {
                prop_assert_eq!(profile.x3d_mode, value);
                prop_assert_eq!(&resolved.why.fields.x3d_mode, &game_origin);
            }
            if let Some(value) = game.disable_split_lock {
                prop_assert_eq!(profile.disable_split_lock, value);
            }
            if let Some(value) = game.power_profile {
                prop_assert_eq!(profile.power_profile, value);
            }
            if let Some(value) = &game.start {
                prop_assert_eq!(&profile.start, value);
            }
            if let Some(value) = &game.stop {
                prop_assert_eq!(&profile.stop, value);
                prop_assert_eq!(&resolved.why.fields.stop, &game_origin);
            }
        }
    }

    /// `ignore`: the game profile has the last word, else the regex profile that won.
    #[test]
    fn ignore_is_decided_by_the_game_profile_then_by_the_regex_profile(
        rule_ignore in proptest::option::of(any::<bool>()),
        game_ignore in proptest::option::of(proptest::option::of(any::<bool>())),
        matches in any::<bool>(),
    ) {
        let mut text = String::from("[[regex]]\nname = \"rule\"\n");
        text.push_str(if matches { "pattern = 'exe$'\n" } else { "pattern = 'never'\n" });
        if let Some(ignore) = rule_ignore {
            text.push_str(&format!("ignore = {ignore}\n"));
        }
        if let Some(game) = game_ignore {
            text.push_str("[games.\"game.exe\"]\n");
            if let Some(ignore) = game {
                text.push_str(&format!("ignore = {ignore}\n"));
            }
        }
        let config = Config::parse(&text).unwrap();
        let proc = Proc { pid: 1, uid: 1000, argv: vec![r"C:\Game.exe".to_string()] };
        let hit = scanner::classify(
            &proc,
            &config.process_names(),
            &config.steam_ids(),
            &config,
            &crate::steamapps::SteamApps::none(),
        );

        let expected = match (game_ignore, matches) {
            // listed: a game unless the game profile itself says ignore
            (Some(game), _) => Some(game.unwrap_or(false)),
            // not listed: the regex profile decides, if it matches at all
            (None, true) => Some(rule_ignore.unwrap_or(false)),
            (None, false) => None,
        };
        prop_assert_eq!(hit.as_ref().map(|hit| hit.ignored), expected);
        if let Some(hit) = hit {
            prop_assert_eq!(config.resolve(&hit.key, hit.regex).profile.ignore, hit.ignored);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// which regex profile wins

proptest! {
    /// Of the profiles that match, the highest priority wins, on a tie the one defined first.
    #[test]
    fn the_winner_is_the_first_of_the_highest_priority(
        rules in rules(),
        name in word(),
        arguments in proptest::collection::vec(word(), 0..3),
    ) {
        let cmdline = arguments.join(" ");
        let winner = compile(&rules).winner(&name, &arguments);
        prop_assert_eq!(winner, expected_winner(&rules, &name, &cmdline));
    }

    /// The order of definition decides only among equal priorities: when all priorities
    /// differ, the profiles can be written in any order and the same one wins.
    #[test]
    fn with_distinct_priorities_the_order_of_definition_is_irrelevant(
        (rules, shuffled) in proptest::collection::vec((simple(), any::<bool>()), 0..8)
            .prop_flat_map(|rules| {
                let rules: Vec<(usize, Rule)> = rules
                    .into_iter()
                    .enumerate()
                    .map(|(index, (simple, cmdline))| (index, (simple, cmdline, index as i32 * 3)))
                    .collect();
                (Just(rules.clone()), Just(rules).prop_shuffle())
            }),
        name in word(),
        arguments in proptest::collection::vec(word(), 0..3),
    ) {
        // rules keep their identity (the first number) through the shuffle
        let winner_of = |rules: &[(usize, Rule)]| {
            let plain: Vec<Rule> = rules.iter().map(|(_, rule)| rule.clone()).collect();
            compile(&plain).winner(&name, &arguments).map(|index| rules[index].0)
        };
        prop_assert_eq!(winner_of(&rules), winner_of(&shuffled));
    }

    /// With equal priorities the order of definition does decide: the first match wins.
    #[test]
    fn with_equal_priorities_the_first_defined_wins(
        simples in proptest::collection::vec(simple(), 0..8),
        priority in -3..=3i32,
        name in word(),
    ) {
        let rules: Vec<Rule> = simples.into_iter().map(|s| (s, false, priority)).collect();
        let first = rules.iter().position(|(simple, _, _)| simple.matches(&name));
        prop_assert_eq!(compile(&rules).winner(&name, &[]), first);
    }
}

// ---------------------------------------------------------------------------------------------
// broken input

proptest! {
    /// Whatever the file contains: the parser answers with a configuration or a message.
    #[test]
    fn any_text_is_parsed_or_rejected_without_a_panic(text in ".{0,200}") {
        if let Err(message) = Config::parse(&text) {
            prop_assert!(!message.is_empty());
        }
    }

    /// The same for texts that look like a configuration, with keys, tables and values in
    /// the wrong place and of the wrong type.
    #[test]
    fn any_almost_configuration_is_parsed_or_rejected_without_a_panic(
        lines in proptest::collection::vec(config_line(), 0..20),
    ) {
        match Config::parse(&lines.join("\n")) {
            Ok(config) => {
                // what was accepted is usable
                let regex = config.regex.winner("wow.exe", &["wow.exe".to_string()]);
                let _ = config.resolve("wow.exe", regex);
                let _ = config.resolve("427520", None);
            }
            Err(message) => prop_assert!(!message.is_empty()),
        }
    }

    /// Any pattern: either it compiles and can be matched against any process, or the error
    /// names the profile. Never a panic, never an accepted pattern that then fails.
    #[test]
    fn any_pattern_compiles_or_is_rejected_with_the_profile_named(
        pattern in pattern(),
        cmdline in any::<bool>(),
        name in ".{0,30}",
        argv in argv(),
    ) {
        let text = format!(
            "[[regex]]\nname = \"probe\"\npattern = {}\ntarget = \"{}\"",
            toml_string(&pattern),
            if cmdline { "cmdline" } else { "name" },
        );
        match Config::parse(&text) {
            Ok(config) => {
                let winner = config.regex.winner(&name, &argv);
                prop_assert!(winner.is_none() || winner == Some(0));
                let _ = config.resolve(&name, winner);
            }
            Err(message) => prop_assert!(message.contains("regex \"probe\""), "{}", message),
        }
    }

    /// Any command line, however odd, is judged without a panic, and a game key is never empty.
    #[test]
    fn any_process_is_judged_without_a_panic(argv in argv(), with_template in any::<bool>()) {
        let text = if with_template { include_str!("templates/wine.toml") } else { "" };
        let config = Config::parse(text).unwrap();
        let name = scanner::process_name(&argv);
        prop_assert_eq!(&name, &name.to_lowercase());
        let proc = Proc { pid: 1, uid: 1000, argv };
        if !proc.argv.is_empty() {
            let hit =
                scanner::classify(
                    &proc,
                    &config.process_names(),
                    &config.steam_ids(),
                    &config,
                    &crate::steamapps::SteamApps::none(),
                );
            if let Some(hit) = hit {
                let _ = config.resolve(&hit.key, hit.regex);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// many profiles

/// One scan with far more profiles and processes than any real system has. The time is
/// printed (`cargo test -- --nocapture many_profiles`); the bound only catches a scan that
/// has become slower by orders of magnitude.
#[test]
fn a_scan_with_very_many_profiles_stays_fast() {
    const PROFILES: usize = 1000;
    const PROCESSES: usize = 2000;

    let mut text = String::new();
    for index in 0..PROFILES {
        // alternately name and command line patterns, none of which matches a native process
        let target = if index % 2 == 0 { "name" } else { "cmdline" };
        text.push_str(&format!(
            "[[regex]]\nname = \"rule-{index}\"\ntarget = \"{target}\"\npattern = '^game-{index}-.*\\.exe$'\npriority = {}\n",
            index % 7
        ));
    }
    for index in 0..PROFILES {
        text.push_str(&format!(
            "[games.\"listed-{index}.exe\"]\nx3d_mode = \"keep\"\n"
        ));
    }
    let parsing = Instant::now();
    let config = Config::parse(&text).unwrap();
    let parsing = parsing.elapsed();

    let procs: Vec<Proc> = (0..PROCESSES)
        .map(|index| {
            let program = match index % 100 {
                // a few games: by regex profile (the worst place: the last ones tried) ...
                0 => format!("game-{}-x.exe", index % PROFILES),
                // ... and by game profile
                1 => format!(r"C:\Games\Listed-{}.exe", index % PROFILES),
                // everything else is an ordinary process no profile matches: every pattern is tried
                _ => format!("/usr/lib/firefox/firefox-{index}"),
            };
            Proc {
                pid: index as u32 + 1,
                uid: 1000,
                argv: vec![
                    program,
                    "--some-long-argument=with/a/path/in/it".to_string(),
                    "-contentproc".to_string(),
                    "{0a1b2c3d-4e5f-6789-abcd-ef0123456789}".to_string(),
                ],
            }
        })
        .collect();

    let names = config.process_names();
    let steam_ids = config.steam_ids();
    let scanning = Instant::now();
    let found = scanner::detect(
        &procs,
        &names,
        &steam_ids,
        &config,
        &crate::steamapps::SteamApps::none(),
    );
    let scanning = scanning.elapsed();
    // 20 processes of each kind, two per game
    for kind in ["listed-", "game-"] {
        let games: Vec<_> = found
            .iter()
            .filter(|(key, _)| key.starts_with(kind))
            .collect();
        assert_eq!(games.len(), 10, "{kind}");
        assert!(games.iter().all(|(_, game)| game.pids.len() == 2), "{kind}");
    }
    assert_eq!(found.len(), 20);

    eprintln!(
        "many_profiles: parsing {PROFILES} regex + {PROFILES} game profiles took {parsing:?}; \
         one scan of {PROCESSES} processes took {scanning:?}"
    );
    assert!(scanning.as_secs() < 30, "one scan took {scanning:?}");
}

// ---------------------------------------------------------------------------------------------
// the socket: whatever a client sends, the daemon answers or refuses, and what it accepts as
// a profile can be written to its file and read back

/// JSON as a client might send it: the keys the protocol knows, and others.
fn json_value() -> impl Strategy<Value = serde_json::Value> {
    use serde_json::Value;
    let key = prop_oneof![
        proptest::sample::select(vec![
            "kind",
            "name",
            "key",
            "pattern",
            "target",
            "priority",
            "ignore",
            "x3d_mode",
            "disable_split_lock",
            "performance",
            "power_profile",
            "start",
            "stop",
            "source",
            "shadowed",
            "order",
            "profile",
            "replaces",
            "if_revision",
            "text",
            "mode",
            "dry_run",
            "pid",
            "argv",
            "limit",
            "games_only",
            "events",
            "profiles",
        ])
        .prop_map(str::to_string),
        ".{0,6}",
    ];
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(|number| serde_json::json!(number)),
        proptest::sample::select(vec![
            "general",
            "regex",
            "game",
            "cache",
            "frequency",
            "keep",
            "cmdline",
            "state",
            "config",
            "effective",
            "merge",
            "replace",
            "wow.exe",
            "427520",
            r"\.exe$",
            "(",
            "[games.1]\nname = \"One\"",
            "version = 9",
        ])
        .prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 6, move |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            proptest::collection::vec((key.clone(), inner), 0..6)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn a_request_line_of_any_bytes_is_parsed_or_refused(line in proptest::collection::vec(any::<u8>(), 0..300)) {
        // no panic; and a refusal is one of the errors the protocol has for a request
        if let Err((_, error)) = crate::socket::parse_request(&line) {
            prop_assert!((-32700..=-32600).contains(&error.kind.code()));
        }
    }

    #[test]
    fn a_request_of_any_json_is_parsed_or_refused(value in json_value()) {
        let line = value.to_string();
        if let Ok((_, method, _)) = crate::socket::parse_request(line.as_bytes()) {
            prop_assert_eq!(Some(method.as_str()), value["method"].as_str());
        }
    }

    #[test]
    fn what_is_accepted_as_a_profile_can_be_written_and_read_back(value in json_value()) {
        use crate::config::{Entry, ProfileSet};
        let serde_json::Value::Object(object) = value else {
            return Ok(());
        };
        let Ok(entry) = Entry::from_json(object) else {
            return Ok(());
        };
        let mut set = ProfileSet::default();
        match entry {
            Entry::General(layer) => set.general = Some(layer),
            Entry::Regex(rule) => set.regex.push(rule),
            Entry::Game(key, game) => {
                prop_assert_eq!(key.to_lowercase(), key.clone());
                set.games.insert(key, game);
            }
        }
        let text = set.to_toml();
        let back = ProfileSet::parse(&text);
        prop_assert!(back.is_ok(), "{:?}\n{}", back.err(), text);
        prop_assert_eq!(back.unwrap().to_toml(), text);
    }
}

/// One app of a made-up app info cache: AppId and the type Steam gives it.
fn steam_app() -> impl Strategy<Value = (u32, Option<&'static str>)> {
    (
        1u32..5_000_000,
        prop_oneof![
            Just(Some("Game")),
            Just(Some("game")),
            Just(Some("Application")),
            Just(Some("Tool")),
            Just(Some("Demo")),
            Just(Some("Config")),
            Just(Some("DLC")),
            Just(None),
        ],
    )
}

proptest! {
    /// Whatever lies in the place of Steam's app info cache, reading it ends without a panic.
    #[test]
    fn any_bytes_as_an_app_info_cache_are_read_without_a_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
        version in 39u8..=42,
    ) {
        // with the right magic number, so that the reading gets past the first check
        let mut magic = bytes.clone();
        if magic.len() >= 4 {
            magic[..4].copy_from_slice(&(0x0756_4400u32 | u32::from(version)).to_le_bytes());
        }
        for data in [&bytes, &magic] {
            let _ = steamapps::parse(data);
            let _ = steamapps::parse_shard(data);
        }
    }

    /// Every version reads back what was written, whatever the apps.
    #[test]
    fn every_version_of_the_cache_reads_back_its_apps(
        apps in proptest::collection::btree_map(1u32..5_000_000, steam_app().prop_map(|a| a.1), 0..40),
        version in 39u8..=41,
    ) {
        let apps: Vec<(u32, Option<&str>)> = apps.into_iter().collect();
        let table = steamapps::parse(&steamapps::fixture::single(version, &apps)).unwrap();
        let flags: Vec<(u32, u32)> = apps
            .iter()
            .map(|(appid, kind)| {
                let flag = match kind {
                    Some("Application") => 2,
                    Some("Tool") => 4,
                    Some("Demo") => 8,
                    _ => 1,
                };
                (*appid, flag)
            })
            .collect();
        let shard = steamapps::parse_shard(&steamapps::fixture::shard(0, &flags)).unwrap();
        for (appid, kind) in &apps {
            let expected = match kind {
                Some("Application") => Some(steamapps::AppType::Application),
                Some("Tool") => Some(steamapps::AppType::Tool),
                _ => None,
            };
            prop_assert_eq!(table.get(*appid), Some(expected));
            prop_assert_eq!(shard.get(*appid), Some(expected));
        }
    }

    /// A cache cut short or with bytes changed is read without a panic and in bounded time.
    #[test]
    fn a_damaged_cache_is_read_without_a_panic(
        apps in proptest::collection::vec(steam_app(), 1..10),
        version in 39u8..=41,
        cut in any::<prop::sample::Index>(),
        changes in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
    ) {
        let mut data = steamapps::fixture::single(version, &apps);
        for (at, byte) in changes {
            let at = at.index(data.len());
            data[at] = byte;
        }
        let shard = steamapps::fixture::shard(3, &[(1, 2), (2, 4), (3, 1)]);
        let mut damaged_shard = shard.clone();
        damaged_shard.truncate(cut.index(shard.len() + 1));
        let started = Instant::now();
        let _ = steamapps::parse(&data[..cut.index(data.len() + 1)]);
        let _ = steamapps::parse(&data);
        let _ = steamapps::parse_shard(&damaged_shard);
        prop_assert!(started.elapsed().as_secs() < 1);
    }
}
