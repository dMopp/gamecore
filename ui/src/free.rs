//! Free settings (`sysfs`, `sysctl`): what the window offers for them and what it says they
//! are for. The daemon says the same in `profiles.list` (`free`); this is for the window
//! without a daemon, from the same data files (`src/free/` of the daemon).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::config::{free_kind, Config, Layer, KEEP};

/// A source of what is said about a setting.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Source {
    pub title: String,
    pub url: String,
}

/// One free setting of the declarative file, as `profiles.list` describes it under `free`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct FreeInfo {
    /// `sysfs` or `sysctl`.
    pub kind: String,
    /// What a profile outside the declarative file may choose besides "keep".
    pub values: Vec<String>,
    /// GameCore's own sentence, for the settings it knows.
    pub about: Option<String>,
    pub sources: Vec<Source>,
    /// The kernel documentation of a sysctl.
    pub docs: Option<String>,
    /// The configuration's own words (`[descriptions]`).
    pub description: Option<String>,
    /// Why the service cannot use the setting on this machine, whatever the value: no such
    /// file, no write permission, a capability or namespace the service lacks. None where it
    /// can, and where nobody asked the service (a configuration file read directly).
    pub unavailable: Option<String>,
}

impl FreeInfo {
    /// What the setting is for, in one text: the configuration's words first, then GameCore's.
    /// None: nobody says anything about it.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<&str> = [self.description.as_deref(), self.about.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        (!parts.is_empty()).then(|| parts.join(" \u{2014} "))
    }

    /// The same in a few words, for a row with little room: the configuration's own words,
    /// else the first sentence of GameCore's.
    pub fn short(&self) -> Option<String> {
        if let Some(description) = &self.description {
            return Some(description.clone());
        }
        let about = self.about.as_deref()?;
        let end = about.find(". ").map_or(about.len(), |end| end + 1);
        Some(about[..end].to_string())
    }

    /// Why the setting cannot be used here, as a sentence: "Not available here: needs
    /// CAP_SYS_ADMIN, which the service does not have."
    pub fn unavailable_text(&self) -> Option<String> {
        let why = self.unavailable.as_deref()?.trim_end_matches('.');
        Some(match why.strip_prefix("not available here: ") {
            Some(rest) => format!("Not available here: {rest}."),
            None => format!("Not available here: {why}."),
        })
    }

    /// The page to read more on: the kernel documentation, else the first source.
    pub fn link(&self) -> Option<&str> {
        self.docs
            .as_deref()
            .or_else(|| self.sources.first().map(|source| source.url.as_str()))
    }
}

#[derive(Deserialize)]
struct Known {
    name: String,
    about: String,
    sources: Vec<Source>,
}

#[derive(Deserialize)]
struct Catalogue {
    setting: Vec<Known>,
}

fn known() -> &'static [Known] {
    static KNOWN: OnceLock<Vec<Known>> = OnceLock::new();
    KNOWN.get_or_init(|| {
        toml::from_str::<Catalogue>(include_str!("../../src/free/known.toml"))
            .map(|catalogue| catalogue.setting)
            .unwrap_or_default()
    })
}

type Index = BTreeMap<(&'static str, &'static str), &'static str>;

fn kernel_docs() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        include_str!("../../src/free/kernel-docs.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut parts = line.split('\t');
                Some(((parts.next()?, parts.next()?), parts.next()?))
            })
            .collect()
    })
}

/// The pages a sysctl may be described on, most likely first (as the daemon's `free.rs`).
fn docs_pages(name: &str) -> &'static [&'static str] {
    let mut parts = name.split('.');
    match (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    ) {
        ("vm", _) => &["admin-guide/sysctl/vm"],
        ("kernel", _) => &["admin-guide/sysctl/kernel"],
        ("fs", _) => &["admin-guide/sysctl/fs"],
        ("abi", _) => &["admin-guide/sysctl/abi"],
        ("user", _) => &["admin-guide/sysctl/user"],
        ("net", "ipv4" | "ipv6") => &["networking/ip-sysctl", "admin-guide/sysctl/net"],
        ("net", _) => &["admin-guide/sysctl/net", "networking/ip-sysctl"],
        _ => &["admin-guide/sysctl/index"],
    }
}

/// The kernel documentation of a sysctl, to its section where there is one.
pub fn kernel_docs_link(name: &str) -> Option<String> {
    if free_kind(name) != "sysctl" {
        return None;
    }
    let word = name.rsplit('.').next()?.replace('/', ".");
    let pages = docs_pages(name);
    let found = pages.iter().find_map(|page| {
        let section = kernel_docs().get(&(*page, word.as_str()))?;
        Some(format!("https://docs.kernel.org/{page}.html#{section}"))
    });
    Some(found.unwrap_or_else(|| format!("https://docs.kernel.org/{}.html", pages[0])))
}

/// The free settings of a configuration file as `profiles.list` would describe them.
pub fn of_config(config: &Config) -> BTreeMap<String, FreeInfo> {
    let layers = std::iter::once(&config.general)
        .chain(config.regex.iter().map(|rule| &rule.layer))
        .chain(config.games.values().map(|game| &game.layer));
    let mut values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for layer in layers {
        for (name, value) in &layer.free {
            let entry = values.entry(name.clone()).or_default();
            if value != KEEP {
                entry.insert(value.clone());
            }
        }
    }
    values
        .into_iter()
        .map(|(name, values)| {
            let known = known().iter().find(|known| known.name == name);
            let info = FreeInfo {
                kind: free_kind(&name).to_string(),
                values: values.into_iter().collect(),
                about: known.map(|k| k.about.split_whitespace().collect::<Vec<_>>().join(" ")),
                sources: known.map(|k| k.sources.clone()).unwrap_or_default(),
                docs: kernel_docs_link(&name),
                description: config.descriptions.get(&name).cloned(),
                // only the service can tell
                unavailable: None,
            };
            (name, info)
        })
        .collect()
}

/// The choices of the editor for one free setting: "Inherit", "Leave alone", then the values
/// the declarative file offers. Returns the labels and which one `value` is (`None`: not set).
pub fn choices(info: &FreeInfo, inherit: &str, value: Option<&str>) -> (Vec<String>, u32) {
    let mut labels = vec![inherit.to_string(), "Leave alone".to_string()];
    labels.extend(info.values.iter().cloned());
    let selected = match value {
        None => 0,
        Some(KEEP) => 1,
        Some(value) => info
            .values
            .iter()
            .position(|offered| offered == value)
            .map_or(0, |index| index as u32 + 2),
    };
    (labels, selected)
}

/// What a choice of [`choices`] sets: None to inherit, else the value as a profile writes it.
pub fn chosen(info: &FreeInfo, selected: u32) -> Option<String> {
    match selected {
        0 => None,
        1 => Some(KEEP.to_string()),
        index => info.values.get(index as usize - 2).cloned(),
    }
}

/// The value a layer sets for a free setting, if any.
pub fn set_in<'a>(layer: &'a Layer, name: &str) -> Option<&'a str> {
    layer.free.get(name).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_a_setting_cannot_be_used_is_one_sentence() {
        let info = |why: &str| FreeInfo {
            unavailable: Some(why.to_string()),
            ..FreeInfo::default()
        };
        assert_eq!(
            info("not available here: needs CAP_SYS_ADMIN, which the service does not have")
                .unavailable_text()
                .as_deref(),
            Some("Not available here: needs CAP_SYS_ADMIN, which the service does not have.")
        );
        assert_eq!(
            info("there is no such file here")
                .unavailable_text()
                .as_deref(),
            Some("Not available here: there is no such file here.")
        );
        assert_eq!(FreeInfo::default().unavailable_text(), None);
    }

    #[test]
    fn the_window_says_the_same_as_the_daemon_without_a_daemon() {
        let config = Config::parse(
            r#"
            [descriptions]
            "vm.compaction_proactiveness" = "Off while playing"
            [default.sysctl]
            "vm.compaction_proactiveness" = 0
            [games.1.sysctl]
            "vm.compaction_proactiveness" = 10
            "vm.swappiness" = "keep"
            [games.1.sysfs]
            "/sys/kernel/mm/transparent_hugepage/enabled" = "always"
            "#,
        )
        .unwrap();
        let free = of_config(&config);
        let compaction = &free["vm.compaction_proactiveness"];
        assert_eq!(compaction.values, ["0", "10"]);
        assert_eq!(compaction.kind, "sysctl");
        assert_eq!(
            compaction.link(),
            Some("https://docs.kernel.org/admin-guide/sysctl/vm.html#compaction-proactiveness")
        );
        let summary = compaction.summary().unwrap();
        assert!(
            summary.starts_with("Off while playing \u{2014} How eagerly"),
            "{summary}"
        );
        assert!(free["vm.swappiness"].values.is_empty());
        assert_eq!(compaction.short().as_deref(), Some("Off while playing"));
        let without = FreeInfo {
            description: None,
            ..compaction.clone()
        };
        assert_eq!(
            without.short().as_deref(),
            Some(
                "How eagerly the kernel compacts memory in the background, 0 to 100 (default 20)."
            )
        );
        let thp = &free["/sys/kernel/mm/transparent_hugepage/enabled"];
        assert_eq!(thp.docs, None);
        assert_eq!(
            thp.link(),
            Some("https://docs.kernel.org/admin-guide/mm/transhuge.html#global-thp-controls")
        );
        assert_eq!(
            kernel_docs_link("net.core.somaxconn").as_deref(),
            Some("https://docs.kernel.org/networking/ip-sysctl.html#tcp-variables")
        );
    }

    #[test]
    fn the_editor_offers_inherit_leave_alone_and_the_declared_values() {
        let info = FreeInfo {
            values: vec!["0".into(), "10".into()],
            ..FreeInfo::default()
        };
        let (labels, selected) = choices(&info, "Inherit", Some("10"));
        assert_eq!(labels, ["Inherit", "Leave alone", "0", "10"]);
        assert_eq!(selected, 3);
        assert_eq!(choices(&info, "Inherit", None).1, 0);
        assert_eq!(choices(&info, "Inherit", Some("keep")).1, 1);
        // a value the file does not offer (any more) is not kept by accident
        assert_eq!(choices(&info, "Inherit", Some("5")).1, 0);
        assert_eq!(chosen(&info, 0), None);
        assert_eq!(chosen(&info, 1).as_deref(), Some("keep"));
        assert_eq!(chosen(&info, 2).as_deref(), Some("0"));
        assert_eq!(chosen(&info, 9), None);
    }
}
