//! The games GameCore has seen start: what the window offers a profile for.
//!
//! Every game the daemon begins to look after – a real start, not one taken over after a
//! restart – leaves an entry here: its key, the name it was shown with, how it was recognised,
//! when it was first and last started, how often, and who played it last. What is no game never
//! gets here: ignored programs, apps Steam calls an application or a tool, Steam's install
//! scripts (`scanner::classify` drops them before a game is ever started).
//!
//! The list lives in `seen.json` in the daemon's state directory (`/var/lib/gamecore`), is
//! written atomically after every change, holds at most `LIMIT` games – the one started
//! longest ago goes first – and a file that cannot be read is put aside, not fatal.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::log;

/// At most this many games are kept.
pub const LIMIT: usize = 500;

/// A file larger than this is no list of ours (500 entries are some 150 KiB).
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// Version of `seen.json`.
const VERSION: u32 = 1;

/// How the key names the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A Steam AppId.
    Steam,
    /// A program name.
    Program,
}

/// What made it a game when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    Steam,
    Profile,
    Regex,
}

/// One game seen starting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenGame {
    pub key: String,
    pub kind: Kind,
    /// The name it was shown with: its profile's name, a Steam game's title, else the key.
    pub name: String,
    pub by: By,
    /// The regex profile that won for it, if one did.
    pub regex: Option<String>,
    /// Unix seconds of the first and the last start.
    pub first_seen: u64,
    pub last_seen: u64,
    pub starts: u64,
    /// Who started it last.
    pub uid: u32,
}

/// A start as the daemon tells it.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub key: String,
    pub kind: Kind,
    pub name: String,
    pub by: By,
    pub regex: Option<String>,
    pub uid: u32,
    pub at: u64,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    games: Vec<SeenGame>,
}

/// The games seen starting, newest first.
#[derive(Debug, Default)]
pub struct Seen {
    path: Option<PathBuf>,
    games: Vec<SeenGame>,
    /// The file could not be written last time; said once until it can again.
    failing: bool,
}

impl Seen {
    /// Kept in memory only (a dry run, the tests).
    pub fn in_memory() -> Seen {
        Seen::default()
    }

    /// The list in `path`. A file that is missing starts an empty list; one that cannot be
    /// read as a list is renamed to `seen.json.broken` and the list starts empty, too.
    pub fn load(path: PathBuf) -> Seen {
        let games = match read(&path) {
            Ok(games) => games,
            Err(None) => Vec::new(),
            Err(Some(error)) => {
                let aside = path.with_extension("json.broken");
                let moved = fs::rename(&path, &aside).is_ok();
                log::warn(format!(
                    "{} cannot be read ({error}); the list of games seen starts empty{}",
                    path.display(),
                    if moved {
                        format!(", the file is kept as {}", aside.display())
                    } else {
                        String::new()
                    }
                ));
                Vec::new()
            }
        };
        let mut seen = Seen {
            path: Some(path),
            games,
            failing: false,
        };
        seen.tidy();
        seen
    }

    /// The games, newest first.
    pub fn games(&self) -> &[SeenGame] {
        &self.games
    }

    /// Note a start and write the list.
    pub fn started(&mut self, start: Start) {
        match self.games.iter_mut().find(|game| game.key == start.key) {
            Some(game) => {
                game.kind = start.kind;
                game.name = start.name;
                game.by = start.by;
                game.regex = start.regex;
                game.uid = start.uid;
                game.last_seen = game.last_seen.max(start.at);
                game.first_seen = game.first_seen.min(start.at);
                game.starts = game.starts.saturating_add(1);
            }
            None => self.games.push(SeenGame {
                key: start.key,
                kind: start.kind,
                name: start.name,
                by: start.by,
                regex: start.regex,
                first_seen: start.at,
                last_seen: start.at,
                starts: 1,
                uid: start.uid,
            }),
        }
        self.tidy();
        self.save();
    }

    /// Drop these keys; returns those that were there, in the order asked.
    pub fn forget(&mut self, keys: &[String]) -> Vec<String> {
        let wanted: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
        let mut forgotten: Vec<String> = Vec::new();
        self.games.retain(|game| {
            let drop = wanted.contains(game.key.as_str());
            if drop {
                forgotten.push(game.key.clone());
            }
            !drop
        });
        if !forgotten.is_empty() {
            self.save();
        }
        // in the order of the request, each once
        let mut ordered = Vec::new();
        for key in keys {
            if forgotten.contains(key) && !ordered.contains(key) {
                ordered.push(key.clone());
            }
        }
        ordered
    }

    /// Newest first, each key once, at most `LIMIT`.
    fn tidy(&mut self) {
        self.games
            .sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.key.cmp(&b.key)));
        let mut keys = BTreeSet::new();
        self.games.retain(|game| keys.insert(game.key.clone()));
        self.games.truncate(LIMIT);
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let file = File {
            version: VERSION,
            games: self.games.clone(),
        };
        let text = serde_json::to_string_pretty(&file).unwrap_or_default();
        match write_atomically(path, &text) {
            Ok(()) => self.failing = false,
            Err(error) => {
                if !self.failing {
                    log::warn(format!(
                        "cannot write {}: {error}; the games seen are kept until the daemon stops",
                        path.display()
                    ));
                }
                self.failing = true;
            }
        }
    }
}

/// The games in `path`. Err(None): there is no file; Err(Some): there is one, but it is no list.
fn read(path: &Path) -> Result<Vec<SeenGame>, Option<String>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(None),
        Err(error) => return Err(Some(error.to_string())),
    };
    if !metadata.is_file() {
        return Err(Some("not a regular file".to_string()));
    }
    if metadata.len() > MAX_FILE {
        return Err(Some(format!(
            "{} bytes, more than a list can be",
            metadata.len()
        )));
    }
    let text = fs::read_to_string(path).map_err(|error| Some(error.to_string()))?;
    let file: File = serde_json::from_str(&text).map_err(|error| Some(error.to_string()))?;
    if file.version > VERSION {
        return Err(Some(format!(
            "version {} is newer than this gamecore knows ({VERSION})",
            file.version
        )));
    }
    Ok(file.games)
}

/// Replace `path` by `text`: written to a file beside it, flushed to the disk, then renamed, so
/// that a crash leaves the old list or the new one, never half of one.
fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn start(key: &str, at: u64) -> Start {
        Start {
            key: key.to_string(),
            kind: if crate::config::is_appid(key) {
                Kind::Steam
            } else {
                Kind::Program
            },
            name: format!("Name of {key}"),
            by: By::Regex,
            regex: Some("wine-games".to_string()),
            uid: 1000,
            at,
        }
    }

    #[test]
    fn a_start_is_counted_and_kept_across_a_restart() {
        let dir = TempDir::new("seen");
        let path = dir.path().join("seen.json");
        let mut seen = Seen::load(path.clone());
        assert!(seen.games().is_empty());
        seen.started(start("wow.exe", 100));
        seen.started(start("3493540", 150));
        let mut again = start("wow.exe", 200);
        again.uid = 1001;
        again.name = "World of Warcraft".to_string();
        seen.started(again);

        let seen = Seen::load(path.clone());
        let games = seen.games();
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].key, "wow.exe", "newest first");
        assert_eq!(
            (
                games[0].first_seen,
                games[0].last_seen,
                games[0].starts,
                games[0].uid
            ),
            (100, 200, 2, 1001)
        );
        assert_eq!(games[0].name, "World of Warcraft");
        assert_eq!(games[1].kind, Kind::Steam);
        // atomic: no file is left beside it, and only root can read it
        assert!(!dir.path().join("seen.json.tmp").exists());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // the form of the file
        let text = fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["games"][0]["kind"], "program");
        assert_eq!(value["games"][0]["by"], "regex");
    }

    #[test]
    fn the_list_is_bounded_and_the_oldest_goes_first() {
        let mut seen = Seen::in_memory();
        for n in 0..LIMIT as u64 + 20 {
            seen.started(start(&format!("game{n}.exe"), 1000 + n));
        }
        assert_eq!(seen.games().len(), LIMIT);
        assert_eq!(seen.games()[0].key, format!("game{}.exe", LIMIT + 19));
        assert!(!seen.games().iter().any(|game| game.key == "game0.exe"));
        assert!(!seen.games().iter().any(|game| game.key == "game19.exe"));
        assert!(seen.games().iter().any(|game| game.key == "game20.exe"));
        // an old game started again is the newest
        seen.started(start("game20.exe", 99_999));
        assert_eq!(seen.games()[0].key, "game20.exe");
    }

    #[test]
    fn forgetting_drops_what_is_there_and_says_so() {
        let dir = TempDir::new("seen");
        let path = dir.path().join("seen.json");
        let mut seen = Seen::load(path.clone());
        seen.started(start("a.exe", 1));
        seen.started(start("b.exe", 2));
        let forgotten = seen.forget(&["b.exe".into(), "nope".into(), "b.exe".into()]);
        assert_eq!(forgotten, ["b.exe"]);
        assert_eq!(Seen::load(path).games().len(), 1);
        assert!(seen.forget(&["nope".into()]).is_empty());
    }

    #[test]
    fn a_broken_file_is_put_aside_and_the_list_starts_empty() {
        for broken in [
            "not json".as_bytes().to_vec(),
            br#"{"version": 1, "games": [{"key": 3}]}"#.to_vec(),
            br#"{"version": 99, "games": []}"#.to_vec(),
            vec![0xff; 100],
            Vec::new(),
        ] {
            let dir = TempDir::new("seen");
            let path = dir.path().join("seen.json");
            fs::write(&path, &broken).unwrap();
            let mut seen = Seen::load(path.clone());
            assert!(seen.games().is_empty());
            assert_eq!(
                fs::read(dir.path().join("seen.json.broken")).unwrap(),
                broken
            );
            // and it is written anew on the next start
            seen.started(start("a.exe", 1));
            assert_eq!(Seen::load(path).games().len(), 1);
        }
        // a directory in its place is no list either, and nothing fails
        let dir = TempDir::new("seen");
        let path = dir.path().join("seen.json");
        fs::create_dir(&path).unwrap();
        let mut seen = Seen::load(path.clone());
        assert!(seen.games().is_empty());
        seen.started(start("a.exe", 1));
        assert_eq!(seen.games().len(), 1);
    }

    #[test]
    fn a_list_that_cannot_be_written_stays_in_memory() {
        let dir = TempDir::new("seen");
        let mut seen = Seen::load(dir.path().join("missing/seen.json"));
        seen.started(start("a.exe", 1));
        seen.started(start("b.exe", 2));
        assert_eq!(seen.games().len(), 2);
        assert!(seen.failing);
    }
}
