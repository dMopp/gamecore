//! Pictures of the games, read from where they already are on this machine: nothing is
//! downloaded. In this order: a picture the user chose for the game, Steam's cache of its
//! library, Steam's grid pictures of shortcuts to games outside Steam, the covers of Lutris
//! and of Faugus Launcher. A game none of them knows gets no picture.

use std::path::{Path, PathBuf};

use crate::config::is_appid;

/// Which picture of a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Art {
    /// Upright, as in the library grid (600×900).
    Poster,
    /// Wide, the banner above a game's page in the library.
    Hero,
}

impl Art {
    /// The files Steam writes for it, best first.
    fn names(self) -> &'static [&'static str] {
        match self {
            Art::Poster => &["library_600x900.jpg", "library_capsule.jpg"],
            Art::Hero => &["library_hero.jpg", "library_header.jpg"],
        }
    }
}

/// The kinds of picture a user can choose for a game.
pub const OWN_KINDS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// The picture of a game, from the first place that has one; `key` is the key of its profile,
/// `name` the name people know it by.
pub fn picture(home: &Path, key: &str, name: &str, art: Art) -> Option<PathBuf> {
    own_picture(home, key)
        .or_else(|| {
            steam_roots(home)
                .iter()
                .find_map(|steam| steam_art(&steam.join("appcache/librarycache"), key, art))
        })
        .or_else(|| {
            steam_roots(home)
                .iter()
                .find_map(|steam| shortcut_art(steam, key, name, art))
        })
        .or_else(|| lutris_art(home, name, art))
        .or_else(|| faugus_art(home, key, name))
}

/// The same for the user running this program.
pub fn picture_here(key: &str, name: &str, art: Art) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    picture(Path::new(&home), key, name, art)
}

/// Where Steam keeps its files: as a package of the system, or as a Flatpak.
fn steam_roots(home: &Path) -> [PathBuf; 2] {
    [
        home.join(".local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ]
}

/// The picture of the game with the Steam AppId `key` in `cache`, if Steam has one: directly in
/// the game's folder, or in one of the folders below it where newer clients put them.
pub fn steam_art(cache: &Path, key: &str, art: Art) -> Option<PathBuf> {
    if !is_appid(key) {
        return None;
    }
    let folder = cache.join(key);
    let below: Vec<PathBuf> = std::fs::read_dir(&folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    art.names().iter().find_map(|name| {
        std::iter::once(folder.clone())
            .chain(below.iter().cloned())
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    })
}

/// The piece of a picture `width`×`height` that has the shape `shape_w`×`shape_h`: as large as
/// it can be, from the middle, as (x, y, w, h). Every card is the same shape, whatever shape
/// the file is.
pub fn cover_piece(width: i32, height: i32, shape_w: i32, shape_h: i32) -> (i32, i32, i32, i32) {
    if width <= 0 || height <= 0 || shape_w <= 0 || shape_h <= 0 {
        return (0, 0, width.max(0), height.max(0));
    }
    let (w, h) = if i64::from(width) * i64::from(shape_h) > i64::from(height) * i64::from(shape_w) {
        // wider than the shape: the sides are cut
        ((height * shape_w / shape_h).max(1), height)
    } else {
        (width, (width * shape_h / shape_w).max(1))
    };
    ((width - w) / 2, (height - h) / 2, w, h)
}

// --- the user's own picture --------------------------------------------------------------

/// Where the pictures the user chose are kept: in their own files, not in the system's.
pub fn own_folder(home: &Path) -> PathBuf {
    home.join(".local/share/gamecore/covers")
}

/// A key as a file name: a program's name may hold characters a file name should not.
fn file_stem(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The picture the user chose for the game, if there is one.
pub fn own_picture(home: &Path, key: &str) -> Option<PathBuf> {
    let folder = own_folder(home);
    let stem = file_stem(key);
    OWN_KINDS
        .iter()
        .map(|kind| folder.join(format!("{stem}.{kind}")))
        .find(|path| path.is_file())
}

/// Keep a copy of `source` as the game's picture, in place of one chosen before.
pub fn choose_own_picture(home: &Path, key: &str, source: &Path) -> std::io::Result<PathBuf> {
    let kind = source
        .extension()
        .and_then(|kind| kind.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|kind| OWN_KINDS.contains(&kind.as_str()))
        .ok_or_else(|| std::io::Error::other("not a PNG, JPEG or WebP picture"))?;
    let folder = own_folder(home);
    std::fs::create_dir_all(&folder)?;
    let target = folder.join(format!("{}.{kind}", file_stem(key)));
    // copied first, the one before removed after: a failed copy leaves the old picture
    let fresh = folder.join(format!(".{}.{kind}.new", file_stem(key)));
    std::fs::copy(source, &fresh)?;
    drop_own_picture(home, key)?;
    std::fs::rename(&fresh, &target)?;
    Ok(target)
}

/// Forget the picture the user chose for the game.
pub fn drop_own_picture(home: &Path, key: &str) -> std::io::Result<()> {
    while let Some(path) = own_picture(home, key) {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

// --- Steam shortcuts to games outside Steam ----------------------------------------------

/// A game added to Steam as a shortcut, from `userdata/<user>/config/shortcuts.vdf`.
#[derive(Debug, Clone, PartialEq)]
struct Shortcut {
    id: u32,
    name: String,
    exe: String,
}

/// The grid picture Steam keeps for the shortcut that starts the game: the program it starts
/// is the game's key, or its name is the game's name.
fn shortcut_art(steam: &Path, key: &str, name: &str, art: Art) -> Option<PathBuf> {
    let users = std::fs::read_dir(steam.join("userdata")).ok()?;
    for user in users.flatten() {
        let config = user.path().join("config");
        let Ok(data) = std::fs::read(config.join("shortcuts.vdf")) else {
            continue;
        };
        let found = shortcuts(&data).into_iter().find(|shortcut| {
            program_name(&shortcut.exe) == key.to_lowercase()
                || shortcut.name.eq_ignore_ascii_case(name)
        });
        let Some(shortcut) = found else { continue };
        let stems = match art {
            Art::Poster => [format!("{}p", shortcut.id), shortcut.id.to_string()],
            Art::Hero => [format!("{}_hero", shortcut.id), shortcut.id.to_string()],
        };
        let grid = config.join("grid");
        let path = stems.iter().find_map(|stem| {
            ["png", "jpg", "jpeg", "webp"]
                .iter()
                .map(|kind| grid.join(format!("{stem}.{kind}")))
                .find(|path| path.is_file())
        });
        if path.is_some() {
            return path;
        }
    }
    None
}

/// A program as profiles name it: the file without its folder, in lower case.
fn program_name(exe: &str) -> String {
    let exe = exe.trim().trim_matches('"');
    exe.rsplit(['/', '\\']).next().unwrap_or(exe).to_lowercase()
}

/// The shortcuts in Steam's binary key-value file.
fn shortcuts(data: &[u8]) -> Vec<Shortcut> {
    let mut found = Vec::new();
    let mut reader = Reader { data, at: 0 };
    reader.map(&mut found, 0);
    found
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn text(&mut self) -> Option<String> {
        let rest = self.data.get(self.at..)?;
        let end = rest.iter().position(|byte| *byte == 0)?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.at += end + 1;
        Some(text)
    }

    fn bytes(&mut self, count: usize) -> Option<&[u8]> {
        let bytes = self.data.get(self.at..self.at + count)?;
        self.at += count;
        Some(bytes)
    }

    /// One map up to its end mark; each map with an id, a name and a program is a shortcut.
    fn map(&mut self, found: &mut Vec<Shortcut>, depth: usize) -> Option<()> {
        if depth > 16 {
            return None;
        }
        let (mut id, mut name, mut exe) = (None, None, None);
        loop {
            let kind = *self.data.get(self.at)?;
            self.at += 1;
            match kind {
                0x08 => break,
                0x00 => {
                    self.text()?;
                    self.map(found, depth + 1)?;
                }
                0x01 => {
                    let key = self.text()?.to_lowercase();
                    let value = self.text()?;
                    match key.as_str() {
                        "appname" => name = Some(value),
                        "exe" => exe = Some(value),
                        _ => {}
                    }
                }
                0x02 => {
                    let key = self.text()?.to_lowercase();
                    let value = u32::from_le_bytes(self.bytes(4)?.try_into().ok()?);
                    if key == "appid" {
                        id = Some(value);
                    }
                }
                0x03 => {
                    self.text()?;
                    self.bytes(4)?;
                }
                0x07 => {
                    self.text()?;
                    self.bytes(8)?;
                }
                _ => return None,
            }
        }
        if let (Some(id), Some(name), Some(exe)) = (id, name, exe) {
            found.push(Shortcut { id, name, exe });
        }
        Some(())
    }
}

// --- other launchers ----------------------------------------------------------------------

/// A name as Lutris makes its slugs of it: "Oaken Tower" is "oaken-tower".
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_string()
}

/// The cover (upright) or banner (wide) Lutris keeps of the game, by its name.
fn lutris_art(home: &Path, name: &str, art: Art) -> Option<PathBuf> {
    let slug = slug(name);
    if slug.is_empty() {
        return None;
    }
    let folder = match art {
        Art::Poster => "coverart",
        Art::Hero => "banners",
    };
    [
        home.join(".local/share/lutris"),
        home.join(".var/app/net.lutris.Lutris/data/lutris"),
    ]
    .iter()
    .map(|lutris| lutris.join(folder).join(format!("{slug}.jpg")))
    .find(|path| path.is_file())
}

/// The cover Faugus Launcher keeps of the game: the entry of its list that starts the game's
/// program or has the game's name.
fn faugus_art(home: &Path, key: &str, name: &str) -> Option<PathBuf> {
    let list = home.join(".local/share/faugus-launcher/games.json");
    let games: serde_json::Value = serde_json::from_slice(&std::fs::read(list).ok()?).ok()?;
    games.as_array()?.iter().find_map(|game| {
        let path = game["path"].as_str().unwrap_or_default();
        let title = game["title"].as_str().unwrap_or_default();
        let ours = program_name(path) == key.to_lowercase() || title.eq_ignore_ascii_case(name);
        let cover = PathBuf::from(game["cover"].as_str().filter(|cover| !cover.is_empty())?);
        (ours && cover.is_file()).then_some(cover)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gamecore-art-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_games_picture_is_found_where_steam_keeps_it_and_nowhere_else() {
        let cache = scratch("cache");
        std::fs::create_dir_all(cache.join("1942280/b71b")).unwrap();
        std::fs::create_dir_all(cache.join("3400960/4d5f")).unwrap();
        std::fs::write(cache.join("1942280/library_600x900.jpg"), b"x").unwrap();
        std::fs::write(cache.join("1942280/b71b/library_hero.jpg"), b"x").unwrap();
        std::fs::write(cache.join("3400960/4d5f/library_header.jpg"), b"x").unwrap();

        assert_eq!(
            steam_art(&cache, "1942280", Art::Poster),
            Some(cache.join("1942280/library_600x900.jpg"))
        );
        assert_eq!(
            steam_art(&cache, "1942280", Art::Hero),
            Some(cache.join("1942280/b71b/library_hero.jpg"))
        );
        // no hero: the header stands in; no poster at all: none
        assert_eq!(
            steam_art(&cache, "3400960", Art::Hero),
            Some(cache.join("3400960/4d5f/library_header.jpg"))
        );
        assert_eq!(steam_art(&cache, "3400960", Art::Poster), None);
        // a program name is no Steam game, an AppId without a folder has no picture
        assert_eq!(steam_art(&cache, "wow.exe", Art::Poster), None);
        assert_eq!(steam_art(&cache, "427520", Art::Poster), None);
        std::fs::remove_dir_all(&cache).unwrap();
    }

    /// Steam's binary key-value file with one shortcut.
    fn shortcuts_file(id: u32, name: &str, exe: &str) -> Vec<u8> {
        let mut data = vec![0x00];
        data.extend(b"shortcuts\0");
        data.push(0x00);
        data.extend(b"0\0");
        data.push(0x02);
        data.extend(b"appid\0");
        data.extend(id.to_le_bytes());
        data.push(0x01);
        data.extend(b"AppName\0");
        data.extend(name.as_bytes());
        data.push(0);
        data.push(0x01);
        data.extend(b"Exe\0");
        data.extend(exe.as_bytes());
        data.push(0);
        data.push(0x02);
        data.extend(b"LastPlayTime\0");
        data.extend(7u32.to_le_bytes());
        data.push(0x00);
        data.extend(b"tags\0");
        data.push(0x08);
        data.extend([0x08, 0x08, 0x08]);
        data
    }

    #[test]
    fn a_game_outside_steam_gets_the_picture_a_launcher_keeps_of_it() {
        let home = scratch("home");
        // a shortcut in Steam with a grid picture
        let config = home.join(".local/share/Steam/userdata/72898/config");
        std::fs::create_dir_all(config.join("grid")).unwrap();
        std::fs::write(
            config.join("shortcuts.vdf"),
            shortcuts_file(3_000_000_123, "World of Warcraft", "\"/games/WoW/Wow.exe\""),
        )
        .unwrap();
        std::fs::write(config.join("grid/3000000123p.png"), b"x").unwrap();
        assert_eq!(
            picture(&home, "wow.exe", "Something", Art::Poster),
            Some(config.join("grid/3000000123p.png"))
        );
        // no hero for it: the wide grid picture is missing too, so there is none
        assert_eq!(picture(&home, "wow.exe", "Something", Art::Hero), None);

        // Lutris by the name, Faugus by the program
        let lutris = home.join(".local/share/lutris/coverart");
        std::fs::create_dir_all(&lutris).unwrap();
        std::fs::write(lutris.join("heroes-of-the-storm.jpg"), b"x").unwrap();
        assert_eq!(
            picture(
                &home,
                "heroesofthestorm_x64.exe",
                "Heroes of the Storm",
                Art::Poster
            ),
            Some(lutris.join("heroes-of-the-storm.jpg"))
        );
        let faugus = home.join(".local/share/faugus-launcher");
        std::fs::create_dir_all(faugus.join("covers")).unwrap();
        std::fs::write(faugus.join("covers/doom.png"), b"x").unwrap();
        std::fs::write(
            faugus.join("games.json"),
            serde_json::json!([{
                "title": "DOOM",
                "path": "/games/doom/DOOMx64.exe",
                "cover": faugus.join("covers/doom.png"),
            }])
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            picture(&home, "doomx64.exe", "Doom Eternal", Art::Poster),
            Some(faugus.join("covers/doom.png"))
        );

        // the user's own picture comes before all of them, and can be taken back
        let chosen = home.join("mine.JPG");
        std::fs::write(&chosen, b"y").unwrap();
        let kept = choose_own_picture(&home, "wow.exe", &chosen).unwrap();
        assert_eq!(kept, own_folder(&home).join("wow.exe.jpg"));
        assert_eq!(
            picture(&home, "wow.exe", "Something", Art::Poster),
            Some(kept.clone())
        );
        assert_eq!(
            picture(&home, "wow.exe", "Something", Art::Hero),
            Some(kept)
        );
        assert!(choose_own_picture(&home, "wow.exe", &home.join("notes.txt")).is_err());
        drop_own_picture(&home, "wow.exe").unwrap();
        assert_eq!(own_picture(&home, "wow.exe"), None);

        assert_eq!(picture(&home, "unknown.exe", "Unknown", Art::Poster), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn every_picture_is_cut_to_the_shape_of_a_poster_from_its_middle() {
        // Steam's poster is the shape already
        assert_eq!(cover_piece(600, 900, 2, 3), (0, 0, 600, 900));
        // a square one loses its sides, a very wide one most of them
        assert_eq!(cover_piece(1000, 1000, 2, 3), (167, 0, 666, 1000));
        assert_eq!(cover_piece(3840, 400, 2, 3), (1787, 0, 266, 400));
        // a tall one loses top and bottom
        assert_eq!(cover_piece(600, 1200, 2, 3), (0, 150, 600, 900));
        // the banner of the running game: a wide shape from a wide picture
        let (_, _, w, h) = cover_piece(3840, 1240, 560, 190);
        assert_eq!((w, h), (3654, 1240));
    }

    #[test]
    fn names_become_the_slugs_lutris_uses() {
        assert_eq!(slug("Oaken Tower"), "oaken-tower");
        assert_eq!(
            slug("Dwarves: Glory, Death and Loot"),
            "dwarves-glory-death-and-loot"
        );
        assert_eq!(slug("9 Kings"), "9-kings");
        assert_eq!(program_name("\"C:\\Games\\WoW\\Wow.exe\""), "wow.exe");
    }
}
