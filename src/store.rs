//! The two configuration files on disk (docs/configuration.md, "Profiles made while the daemon runs"): the
//! declarative one is only read, the second one is written by the daemon and by nobody else.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::config::{Config, Document, ProfileSet};
use crate::log;

pub const DEFAULT_CONFIG: &str = "/etc/gamecore/config.toml";
const DEFAULT_STATE_DIR: &str = "/var/lib/gamecore";
const STATE_FILE: &str = "profiles.toml";

/// More than the daemon ever writes: a request that changes profiles is limited to a quarter of
/// this. A larger file is not the daemon's and is not read into memory.
const MAX_STATE_BYTES: u64 = 1 << 20;

const HEADER: &str = "\
# Written by the GameCore daemon: the profiles made in the UI or with 'gamecore call'.
# Do not edit by hand while the daemon runs, it overwrites this file. An entry here replaces
# the entry of the same name in the declarative configuration (/etc/gamecore/config.toml).
";

/// Where the daemon keeps what it writes for good: what systemd hands it for
/// `StateDirectory=`, else the usual place.
pub fn state_dir() -> PathBuf {
    std::env::var("STATE_DIRECTORY")
        .ok()
        .and_then(|dirs| dirs.split(':').next().map(PathBuf::from))
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR))
}

/// The two files, and how the last look at the second one went.
pub struct Store {
    /// The declarative file named on the command line. None: the system one, if it exists.
    config: Option<String>,
    state: PathBuf,
    /// Why the second layer is not in use: its file is there and cannot be read as profiles.
    state_error: Option<String>,
}

impl Store {
    pub fn new(config: Option<String>, state_dir: &Path) -> Store {
        Store {
            config,
            state: state_dir.join(STATE_FILE),
            state_error: None,
        }
    }

    /// The declarative file in use: the one named, else the system one.
    pub fn config_path(&self) -> &str {
        self.config.as_deref().unwrap_or(DEFAULT_CONFIG)
    }

    pub fn config_present(&self) -> bool {
        Path::new(self.config_path()).exists()
    }

    pub fn state_path(&self) -> &Path {
        &self.state
    }

    pub fn state_present(&self) -> bool {
        self.state.exists()
    }

    /// The files the configuration comes from, in words, naming only what is there:
    /// "/etc/gamecore/config.toml and /var/lib/gamecore/profiles.toml".
    pub fn files(&self) -> String {
        let declarative = if self.config_present() {
            self.config_path().to_string()
        } else {
            format!("the built-in defaults (there is no {})", self.config_path())
        };
        if self.state_present() {
            format!("{declarative} and {}", self.state.display())
        } else {
            declarative
        }
    }

    pub fn state_error(&self) -> Option<&str> {
        self.state_error.as_deref()
    }

    /// Both files as one configuration.
    ///
    /// The declarative file: the one named, else the system one, and with neither present the
    /// built-in defaults; a mistake in it is the error. The second file is the daemon's own:
    /// a mistake in it must not keep the daemon from starting, so it is reported, the file is
    /// left as it is and the declarative file applies alone.
    pub fn load(&mut self) -> Result<Config, String> {
        let document = match &self.config {
            Some(path) => read_document(path)?,
            None if Path::new(DEFAULT_CONFIG).exists() => read_document(DEFAULT_CONFIG)?,
            None => Document::parse("")?,
        };
        let state = match self.read_state() {
            Ok(state) => {
                self.state_error = None;
                state
            }
            Err(error) => {
                log::warn(format!(
                    "{error}; the profiles in it are not in use, the declarative \
                     configuration applies alone"
                ));
                self.state_error = Some(error);
                ProfileSet::default()
            }
        };
        let mut config = Config::new(document, state);
        let roots = crate::hardware::Roots::system();
        config
            .one_name_per_file(&|name| crate::free::file_name(name, &roots))
            .map_err(|error| format!("{}: {error}", self.config_path()))?;
        // a free setting the declarative file does not offer (any more) is not used
        for refused in &config.refused {
            log::warn(format!(
                "{}: {refused}; that free setting is not in use",
                self.state.display()
            ));
        }
        Ok(config)
    }

    fn read_state(&self) -> Result<ProfileSet, String> {
        let name = self.state.display();
        let file = match fs::File::open(&self.state) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ProfileSet::default())
            }
            Err(error) => return Err(format!("{name}: {error}")),
        };
        let mut text = String::new();
        file.take(MAX_STATE_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| format!("{name}: {error}"))?;
        if text.len() as u64 > MAX_STATE_BYTES {
            return Err(format!("{name}: larger than {MAX_STATE_BYTES} bytes"));
        }
        ProfileSet::parse(&text).map_err(|error| format!("{name}: {error}"))
    }

    /// Replace the second file by `profiles`. The text is read back before it is written, the
    /// file is complete before it gets its name, and it is on disk before this returns.
    /// Returns the profiles as the file holds them.
    pub fn save(&mut self, profiles: &ProfileSet) -> Result<ProfileSet, String> {
        let text = format!("{HEADER}\n{}", profiles.to_toml());
        let name = self.state.display();
        if text.len() as u64 > MAX_STATE_BYTES {
            return Err(format!(
                "{name}: would be larger than {MAX_STATE_BYTES} bytes"
            ));
        }
        let written = ProfileSet::parse(&text).map_err(|error| {
            format!("{name}: refusing to write what cannot be read back: {error}")
        })?;
        write_atomically(&self.state, &text).map_err(|error| format!("{name}: {error}"))?;
        self.state_error = None;
        Ok(written)
    }
}

fn read_document(path: &str) -> Result<Document, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    Document::parse(&text).map_err(|e| format!("{path}: {e}"))
}

/// Readable by everyone, like the declarative file: what is in it is no secret, and
/// `gamecore scan` reads it without root.
fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("/"));
    let tmp = path.with_extension("toml.tmp");
    // a leftover would keep its old mode
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        // the new name is on disk once its directory is
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Source, X3dMode};
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn store(dir: &TempDir, declared: &str) -> Store {
        let config = dir.path().join("config.toml");
        fs::write(&config, declared).unwrap();
        Store::new(Some(config.to_str().unwrap().to_string()), dir.path())
    }

    #[test]
    fn a_missing_second_file_is_no_second_layer() {
        let dir = TempDir::new("store");
        let mut store = store(&dir, "[games.1]\nname = \"One\"");
        let config = store.load().unwrap();
        assert!(config.state.is_empty() && store.state_error().is_none());
        assert!(!store.state_present() && store.config_present());
        // `run --verbose` names only the files there are
        let file = dir.path().join("config.toml");
        assert_eq!(store.files(), file.display().to_string());
        fs::write(store.state_path(), "").unwrap();
        assert_eq!(
            store.files(),
            format!("{} and {}", file.display(), store.state_path().display())
        );
        let missing = dir.path().join("none.toml").display().to_string();
        let bare = Store::new(Some(missing.clone()), &dir.path().join("no-state"));
        assert_eq!(
            bare.files(),
            format!("the built-in defaults (there is no {missing})")
        );
        assert_eq!(config.games["1"].name, "One");
    }

    #[test]
    fn saved_profiles_are_loaded_again_on_top_of_the_declarative_file() {
        let dir = TempDir::new("store");
        let mut store = store(&dir, "[games.1]\nname = \"One\"\nx3d_mode = \"keep\"");
        let config = store.load().unwrap();
        let wanted = ProfileSet::parse("[games.1]\nx3d_mode = \"frequency\"\n[games.2]").unwrap();
        let written = store.save(&wanted).unwrap();
        assert_eq!(written.games.len(), 2);

        let file = dir.path().join("profiles.toml");
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.starts_with("# Written by the GameCore daemon"),
            "{text}"
        );
        assert!(text.contains("\nversion = 1\n"), "{text}");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert!(!dir.path().join("profiles.toml.tmp").exists());

        // what a daemon that starts now sees
        let again = store.load().unwrap();
        assert_eq!(again.games["1"].source, Source::State);
        assert_eq!(again.games["1"].layer.x3d_mode, Some(X3dMode::Frequency));
        assert_eq!(
            again.games["1"].name, "1",
            "the entry is replaced as a whole"
        );
        assert!(again.games.contains_key("2"));
        assert_eq!(config.games.len(), 1);

        // saving nothing leaves a file without profiles
        store.save(&ProfileSet::default()).unwrap();
        assert!(store.load().unwrap().state.is_empty());
    }

    #[test]
    fn a_broken_second_file_is_reported_left_alone_and_not_in_use() {
        let dir = TempDir::new("store");
        let mut store = store(&dir, "[games.1]\nname = \"One\"");
        let file = dir.path().join("profiles.toml");
        for broken in [
            "[games.1\n",
            "version = 9",
            "poll_interval = 1",
            "[[regex]]\nname = \"a\"\npattern = '('",
            "\u{0}\u{1}",
        ] {
            fs::write(&file, broken).unwrap();
            let config = store.load().unwrap();
            let error = store.state_error().expect(broken);
            assert!(error.contains("profiles.toml"), "{error}");
            assert!(config.state.is_empty());
            assert_eq!(config.games["1"].name, "One");
            assert_eq!(fs::read_to_string(&file).unwrap(), broken, "left as it is");
        }
        // not text at all, and far too large
        fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        store.load().unwrap();
        assert!(store.state_error().is_some());
        fs::write(&file, "#".repeat(MAX_STATE_BYTES as usize + 1)).unwrap();
        store.load().unwrap();
        assert!(store.state_error().unwrap().contains("larger than"));

        // a mistake in the declarative file is an error, as before
        fs::write(dir.path().join("config.toml"), "bogus = 1").unwrap();
        assert!(store.load().unwrap_err().contains("bogus"));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_an_error_and_changes_nothing() {
        let dir = TempDir::new("store");
        let mut store = Store::new(None, &dir.path().join("missing-directory"));
        let error = store.save(&ProfileSet::default()).unwrap_err();
        assert!(error.contains("profiles.toml"), "{error}");
        assert!(!store.state_present());
    }

    #[test]
    fn the_state_directory_comes_from_systemd() {
        // the variable is read by nothing else in the tests
        std::env::set_var("STATE_DIRECTORY", "/var/lib/first:/var/lib/second");
        assert_eq!(state_dir(), PathBuf::from("/var/lib/first"));
        std::env::remove_var("STATE_DIRECTORY");
        assert_eq!(state_dir(), PathBuf::from("/var/lib/gamecore"));
    }
}
