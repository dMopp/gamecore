//! The same as the daemon's `src/measure/flatpak.rs`, for the window's Benchmark page.
//!
//! Steam as a Flatpak (`com.valvesoftware.Steam`): whether it is installed, whether MangoHud's
//! Flatpak extension is, which configuration MangoHud in it reads, and where its log lands on
//! the host. Only reads.
//!
//! What this rests on (read on 2026-11-30):
//!
//! - Flatpak 1.18.4, `common/flatpak-context.c`: inside the sandbox `XDG_CONFIG_HOME` is
//!   `~/.var/app/APPID/config` (`flatpak_context_apply_env_appid`); a permission
//!   `xdg-config/SUBDIR` bind-mounts the host's `~/.config/SUBDIR` over
//!   `~/.var/app/APPID/config/SUBDIR`, read-only with `:ro`, and only when the host's exists
//!   ("Special case subdirectories of the cache, config and data xdg dirs" in
//!   `flatpak_context_append_bwrap_filesystem`); `--persist=DIR` bind-mounts
//!   `~/.var/app/APPID/DIR` over `~/DIR` when the app has no access to the real home
//!   directory; `~/.var/app/APPID` itself stays visible at its own path. The installed app's
//!   permissions are the keys `filesystems` and `persistent` of the group `[Context]` of its
//!   `metadata`, changed by `flatpak override` in `overrides/APPID` (a leading `!` takes one
//!   away).
//! - The Steam Flatpak's manifest (flathub/com.valvesoftware.Steam): `--persist=.` and, since
//!   2026-03-27 (commit 4151c04f), `--filesystem=xdg-config/MangoHud:ro`; its `PATH` is
//!   `/app/bin:/app/utils/bin:/usr/bin`, so the `mangohud` script of the extension is not on
//!   it, and `MANGOHUD=1` turns the Vulkan layer on.
//! - MangoHud (`src/file_utils.cpp`, `src/config.cpp`, `src/logging.cpp`): the configuration is
//!   `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf` (else `~/.config/…`), the log goes to
//!   `output_folder`, `$HOME` when it is not set.
//! - The extension `org.freedesktop.Platform.VulkanLayer.MangoHud` (Flathub), installed as a
//!   runtime: `flatpak install flathub org.freedesktop.Platform.VulkanLayer.MangoHud`.
//!
//! So with a current Steam Flatpak and a `~/.config/MangoHud` on the host, MangoHud in Flatpak
//! Steam reads that folder; without one it reads `~/.var/app/com.valvesoftware.Steam/config/
//! MangoHud`. A log it writes to `~/mangologs` or `$HOME` lands in
//! `~/.var/app/com.valvesoftware.Steam/mangologs` or `~/.var/app/com.valvesoftware.Steam`.

use std::fs;
use std::path::{Path, PathBuf};

pub const STEAM: &str = "com.valvesoftware.Steam";
pub const EXTENSION: &str = "org.freedesktop.Platform.VulkanLayer.MangoHud";
/// The permission that shares the host's MangoHud configuration with the sandbox.
const SHARED_CONFIG: &str = "xdg-config/MangoHud";

/// Steam as a Flatpak, as installed for this user or for the whole system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steam {
    /// Installed for this user only (`flatpak install --user`).
    pub user: bool,
    /// Where MangoHud's extension is installed; None: it is not.
    pub extension: Option<PathBuf>,
    /// It may read the host's `~/.config/MangoHud` (permission `xdg-config/MangoHud`).
    pub shares_config: bool,
    /// Its home directory is `~/.var/app/com.valvesoftware.Steam` on the host
    /// (`--persist=.`, no access to the real one).
    pub persists_home: bool,
    /// `~/.var/app/com.valvesoftware.Steam`.
    pub app_dir: PathBuf,
}

/// The installations: this user's, then the system's (below `root`, `/` but in tests).
fn installations(root: &Path, home: &Path) -> [(PathBuf, bool); 2] {
    [
        (home.join(".local/share/flatpak"), true),
        (root.join("var/lib/flatpak"), false),
    ]
}

/// The entries of a list key of `[Context]` in a keyfile.
fn context_list(text: &str, key: &str) -> Vec<String> {
    let mut group = "";
    let mut list = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = name;
        } else if group == "Context" {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim() == key {
                    list.extend(
                        value
                            .split(';')
                            .map(str::trim)
                            .filter(|entry| !entry.is_empty())
                            .map(str::to_string),
                    );
                }
            }
        }
    }
    list
}

/// A filesystem permission without its mode: `xdg-config/MangoHud:ro` → `xdg-config/MangoHud`.
fn without_mode(entry: &str) -> &str {
    entry
        .rsplit_once(':')
        .filter(|(_, mode)| matches!(*mode, "ro" | "rw" | "create"))
        .map_or(entry, |(path, _)| path.trim_end_matches('/'))
}

/// Lay `more` over `list`: an entry is added, `!entry` takes it away.
fn apply(list: &mut Vec<String>, more: Vec<String>) {
    for entry in more {
        match entry.strip_prefix('!') {
            Some(gone) => list.retain(|have| without_mode(have) != without_mode(gone)),
            None => {
                list.retain(|have| without_mode(have) != without_mode(&entry));
                list.push(entry);
            }
        }
    }
}

/// Steam as a Flatpak for the user whose home is `home`, if it is installed.
pub fn find(root: &Path, home: &Path) -> Option<Steam> {
    let installations = installations(root, home);
    let (installation, user) = installations
        .iter()
        .find(|(dir, _)| dir.join("app").join(STEAM).is_dir())?;
    let metadata = fs::read_to_string(
        installation
            .join("app")
            .join(STEAM)
            .join("current/active/metadata"),
    )
    .unwrap_or_default();
    let mut filesystems = context_list(&metadata, "filesystems");
    let mut persistent = context_list(&metadata, "persistent");
    // the system's overrides, then the user's
    for (dir, _) in installations.iter().rev() {
        let text = fs::read_to_string(dir.join("overrides").join(STEAM)).unwrap_or_default();
        apply(&mut filesystems, context_list(&text, "filesystems"));
        apply(&mut persistent, context_list(&text, "persistent"));
    }
    let has = |list: &[String], wanted: &str| list.iter().any(|e| without_mode(e) == wanted);
    let home_access = has(&filesystems, "home") || has(&filesystems, "host");
    let extension = installations
        .iter()
        .map(|(dir, _)| dir.join("runtime").join(EXTENSION))
        .find(|dir| dir.is_dir());
    Some(Steam {
        user: *user,
        extension,
        shares_config: has(&filesystems, SHARED_CONFIG),
        persists_home: has(&persistent, ".") && !home_access,
        app_dir: home.join(".var/app").join(STEAM),
    })
}

impl Steam {
    /// The configuration folder MangoHud in Flatpak Steam reads, on the host: the host's
    /// (`config_dir`, `~/.config/MangoHud`) when it is shared and there, else its own.
    pub fn config_dir(&self, config_dir: &Path) -> PathBuf {
        if self.shares_config && config_dir.is_dir() {
            config_dir.to_path_buf()
        } else {
            self.own_config_dir()
        }
    }

    /// `~/.var/app/com.valvesoftware.Steam/config/MangoHud`.
    pub fn own_config_dir(&self) -> PathBuf {
        self.app_dir.join("config/MangoHud")
    }

    /// Where a folder, as the game in the sandbox names it, is on the host: below the home
    /// directory it is below `~/.var/app/com.valvesoftware.Steam` (`--persist=.`), except a
    /// path into that folder itself, which is the same inside and out.
    pub fn on_host(&self, folder: &Path, home: &Path) -> PathBuf {
        if !self.persists_home || folder.starts_with(&self.app_dir) {
            return folder.to_path_buf();
        }
        match folder.strip_prefix(home) {
            Ok(rest) if rest.as_os_str().is_empty() => self.app_dir.clone(),
            Ok(rest) => self.app_dir.join(rest),
            Err(_) => folder.to_path_buf(),
        }
    }

    /// The command that installs MangoHud's extension into the same installation.
    pub fn install_extension(&self) -> String {
        format!(
            "flatpak install{} flathub {EXTENSION}",
            if self.user { " --user" } else { "" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let path =
                std::env::temp_dir().join(format!("gamecore-ui-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A Steam Flatpak as Flathub's manifest has it today.
    pub const METADATA: &str = "[Application]\nname=com.valvesoftware.Steam\n\
        runtime=org.freedesktop.Platform/x86_64/25.08\n\n[Context]\n\
        shared=network;ipc;\nfilesystems=xdg-music:ro;xdg-pictures:ro;xdg-config/MangoHud:ro;\
        /media;/run/media;\npersistent=.;\n";

    fn install(root: &Path, metadata: &str) {
        let app = root.join("var/lib/flatpak/app").join(STEAM);
        fs::create_dir_all(app.join("current/active")).unwrap();
        fs::write(app.join("current/active/metadata"), metadata).unwrap();
    }

    #[test]
    fn steam_as_a_flatpak_is_found_with_its_permissions() {
        let dir = TempDir::new("flatpak-steam");
        let (root, home) = (dir.path().join("root"), dir.path().join("home"));
        assert_eq!(find(&root, &home), None);

        install(&root, METADATA);
        let steam = find(&root, &home).unwrap();
        assert!(!steam.user);
        assert!(steam.shares_config && steam.persists_home);
        assert_eq!(steam.extension, None);
        assert_eq!(steam.app_dir, home.join(".var/app/com.valvesoftware.Steam"));
        assert_eq!(
            steam.install_extension(),
            "flatpak install flathub org.freedesktop.Platform.VulkanLayer.MangoHud"
        );

        let extension = root.join("var/lib/flatpak/runtime").join(EXTENSION);
        fs::create_dir_all(extension.join("x86_64/25.08")).unwrap();
        assert_eq!(find(&root, &home).unwrap().extension, Some(extension));

        // the user's override takes the shared configuration away, and gives the home
        let overrides = home.join(".local/share/flatpak/overrides");
        fs::create_dir_all(&overrides).unwrap();
        fs::write(
            overrides.join(STEAM),
            "[Context]\nfilesystems=!xdg-config/MangoHud;home;\n",
        )
        .unwrap();
        let steam = find(&root, &home).unwrap();
        assert!(!steam.shares_config);
        assert!(
            !steam.persists_home,
            "with the real home there is no persisted one"
        );
        // an older Steam Flatpak, from before the permission, installed for the user only
        fs::remove_file(overrides.join(STEAM)).unwrap();
        let app = home.join(".local/share/flatpak/app").join(STEAM);
        fs::create_dir_all(app.join("current/active")).unwrap();
        fs::write(
            app.join("current/active/metadata"),
            METADATA.replace("xdg-config/MangoHud:ro;", ""),
        )
        .unwrap();
        let steam = find(&root, &home).unwrap();
        assert!(steam.user && !steam.shares_config && steam.persists_home);
        assert!(steam.install_extension().contains(" --user "));
    }

    #[test]
    fn the_configuration_it_reads_and_where_its_log_lands() {
        let dir = TempDir::new("flatpak-paths");
        let (root, home) = (dir.path().join("root"), dir.path().join("home"));
        install(&root, METADATA);
        let steam = find(&root, &home).unwrap();
        let host = home.join(".config/MangoHud");
        // no MangoHud folder on the host: its own
        assert_eq!(steam.config_dir(&host), steam.own_config_dir());
        fs::create_dir_all(&host).unwrap();
        assert_eq!(steam.config_dir(&host), host);

        assert_eq!(steam.on_host(&home, &home), steam.app_dir);
        assert_eq!(
            steam.on_host(&home.join("mangologs"), &home),
            steam.app_dir.join("mangologs")
        );
        let inside = steam.app_dir.join("mangologs");
        assert_eq!(steam.on_host(&inside, &home), inside);
        assert_eq!(
            steam.on_host(Path::new("/media/logs"), &home),
            PathBuf::from("/media/logs")
        );
    }
}
