//! Which Steam apps are no games, by Steam's own word.
//!
//! Steam starts more than games through `reaper SteamLaunch AppId=<id>`: Wallpaper Engine, Lossless
//! Scaling, SteamVR. Steam knows what each app is and keeps it in its app info cache, in the
//! player's Steam directory: `appcache/appinfo.vdf`, or, since November 2026, the 256 shard
//! files `appcache/appinfo/appinfo_XX.vdf`. An app whose type there is "Application" or "Tool"
//! is no game; everything else – games, demos, betas, a type GameCore does not know, an app
//! missing from the cache, a cache it cannot read – counts as a game, as it did before.
//!
//! The format is described by SteamDB (github.com/SteamDatabase/SteamAppInfo, README, MIT):
//! versions 39 to 41 are one file of entries with a binary KeyValues blob each
//! (`appinfo/common/type` holds the type as text), version 41 adds a string table for the keys,
//! version 42 splits the file into shards whose index carries the type as a flag. The node
//! types of binary KeyValues are those of ValveKeyValue (github.com/ValveResourceFormat/
//! ValveKeyValue, `KV1BinaryNodeType`, MIT).
//!
//! The files are read as the daemon reads the app manifests: from the home directory of the
//! user the game runs as, with the rights the service has anyway. A file is read again only when
//! its modification time or size changed. Nothing in them can make GameCore fail: a file it
//! cannot make sense of leaves every app a game, and says so once in the debug log.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// What Steam calls an app that is no game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppType {
    Application,
    Tool,
}

impl AppType {
    /// The word Steam uses.
    pub fn as_str(self) -> &'static str {
        match self {
            AppType::Application => "Application",
            AppType::Tool => "Tool",
        }
    }

    /// From `common/type` of the app info. Only the two types that are no games.
    fn from_text(text: &str) -> Option<AppType> {
        if text.eq_ignore_ascii_case("application") {
            Some(AppType::Application)
        } else if text.eq_ignore_ascii_case("tool") {
            Some(AppType::Tool)
        } else {
            None
        }
    }

    /// From the type flag of a shard's index (1 game, 2 application, 4 tool, 8 demo, 32 DLC …).
    fn from_flag(flag: u32) -> Option<AppType> {
        match flag {
            2 => Some(AppType::Application),
            4 => Some(AppType::Tool),
            _ => None,
        }
    }
}

/// The app info files are not read beyond this size (the whole cache of a large library is a
/// few megabytes).
const MAX_FILE: u64 = 256 * 1024 * 1024;

/// How deep binary KeyValues may nest before a blob counts as broken.
const MAX_DEPTH: usize = 64;

/// The apps of one file: for every AppId in it, whether Steam calls it no game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    apps: HashMap<u32, Option<AppType>>,
}

impl Table {
    /// None: the AppId is not in the file. Some(None): it is, and it is no application or tool.
    pub fn get(&self, appid: u32) -> Option<Option<AppType>> {
        self.apps.get(&appid).copied()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.apps.len()
    }
}

/// Bounds-checked reading from a byte slice; every read past the end is an error, none panics.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| format!("ends early, at byte {}", self.pos))?;
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(self.take(8)?);
        Ok(i64::from_le_bytes(bytes))
    }

    /// A string ended by a zero byte, without it.
    fn cstr(&mut self) -> Result<&'a [u8], String> {
        let rest = &self.data[self.pos..];
        let len = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| format!("a string without end, at byte {}", self.pos))?;
        self.pos += len + 1;
        Ok(&rest[..len])
    }

    /// A UTF-16 string ended by a zero code unit.
    fn wide(&mut self) -> Result<(), String> {
        while self.take(2)? != [0, 0] {}
        Ok(())
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
}

/// The version of an app info file, from its magic number: 0x07_56_44 and the version byte.
fn version(magic: u32) -> Result<u8, String> {
    let version = (magic & 0xff) as u8;
    if magic >> 8 != 0x07_56_44 || !(39..=42).contains(&version) {
        return Err(format!("unknown format {magic:#010x}"));
    }
    Ok(version)
}

/// `appcache/appinfo.vdf`, versions 39 to 41.
pub fn parse(data: &[u8]) -> Result<Table, String> {
    let mut reader = Reader::new(data);
    let version = version(reader.u32()?)?;
    if version == 42 {
        return Err("a shard file where one file was expected".to_string());
    }
    reader.u32()?; // universe
    let strings = if version >= 41 {
        let offset = reader.i64()?;
        let offset = usize::try_from(offset)
            .ok()
            .filter(|offset| *offset <= data.len())
            .ok_or_else(|| format!("string table at {offset}, outside the file"))?;
        let mut table = Reader::new(data);
        table.pos = offset;
        let count = table.u32()? as usize;
        // every string takes at least its zero byte
        if count > table.remaining() {
            return Err(format!("{count} strings in {} bytes", table.remaining()));
        }
        let mut strings = Vec::with_capacity(count);
        for _ in 0..count {
            strings.push(String::from_utf8_lossy(table.cstr()?).into_owned());
        }
        Some(strings)
    } else {
        None
    };

    let mut table = Table::default();
    loop {
        let appid = reader.u32()?;
        if appid == 0 {
            return Ok(table);
        }
        let size = reader.u32()? as usize;
        let entry = reader.take(size)?;
        let mut entry = Reader::new(entry);
        // info state, last updated, PICS token, SHA-1, change number; then the SHA-1 of the
        // binary data from version 40 on
        let header = 4 + 4 + 8 + 20 + 4 + if version >= 40 { 20 } else { 0 };
        let found = entry
            .take(header)
            .and_then(|_| app_type(&mut entry, strings.as_deref()));
        // an entry that cannot be read is an app of unknown type, that is a game
        table.apps.insert(appid, found.ok().flatten());
    }
}

/// Where a binary KeyValues blob is while it is read: the type is `appinfo/common/type`.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    Root,
    AppInfo,
    Common,
    Elsewhere,
}

/// `common/type` of one app's binary KeyValues, if it says that the app is no game.
fn app_type(reader: &mut Reader, strings: Option<&[String]>) -> Result<Option<AppType>, String> {
    let mut found = None;
    object(reader, strings, Level::Root, 0, &mut found)?;
    Ok(found)
}

fn key(reader: &mut Reader, strings: Option<&[String]>) -> Result<String, String> {
    match strings {
        Some(strings) => {
            let index = reader.u32()? as usize;
            strings
                .get(index)
                .cloned()
                .ok_or_else(|| format!("key {index} is not in the string table"))
        }
        None => Ok(String::from_utf8_lossy(reader.cstr()?).into_owned()),
    }
}

fn object(
    reader: &mut Reader,
    strings: Option<&[String]>,
    level: Level,
    depth: usize,
    found: &mut Option<AppType>,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("nested too deep".to_string());
    }
    loop {
        let node = reader.u8()?;
        // End and AlternateEnd
        if node == 8 || node == 11 {
            return Ok(());
        }
        let key = key(reader, strings)?;
        match node {
            // ChildObject
            0 => {
                let inner = match level {
                    Level::Root if key.eq_ignore_ascii_case("appinfo") => Level::AppInfo,
                    Level::AppInfo if key.eq_ignore_ascii_case("common") => Level::Common,
                    _ => Level::Elsewhere,
                };
                object(reader, strings, inner, depth + 1, found)?;
            }
            // String
            1 => {
                let value = reader.cstr()?;
                if level == Level::Common && key.eq_ignore_ascii_case("type") {
                    *found = AppType::from_text(&String::from_utf8_lossy(value));
                }
            }
            // Int32, Float32, Pointer, Color
            2..=4 | 6 => {
                reader.take(4)?;
            }
            // WideString
            5 => reader.wide()?,
            // UInt64, Int64
            7 | 10 => {
                reader.take(8)?;
            }
            // BinaryBlob
            9 => {
                let len = reader.u32()? as usize;
                reader.take(len)?;
            }
            other => return Err(format!("unknown node type {other}")),
        }
    }
}

/// One shard `appcache/appinfo/appinfo_XX.vdf`, version 42: only its index is read, which
/// carries the type of each app as a flag.
pub fn parse_shard(data: &[u8]) -> Result<Table, String> {
    let mut reader = Reader::new(data);
    let version = version(reader.u32()?)?;
    if version != 42 {
        return Err(format!("version {version} where a shard file was expected"));
    }
    // universe, shard index, shard count
    reader.take(12)?;
    let count = reader.u32()? as usize;
    let index_size = reader.u32()? as usize;
    // string count, string table size, data size, two CRCs
    reader.take(20)?;
    let index = reader.take(index_size)?;
    // an entry is at least its four numbers
    if count > index.len() / 16 {
        return Err(format!("{count} apps in an index of {} bytes", index.len()));
    }
    let mut index = Reader::new(index);
    let mut table = Table::default();
    for _ in 0..count {
        let appid = index.u32()?;
        index.take(8)?; // data offset and size
        let summary_size = index.u32()? as usize;
        let summary = index.take(summary_size)?;
        // change number, last updated, PICS token, prerelease, SHA-1; then the type
        let flag = summary
            .get(37..41)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        table.apps.insert(appid, flag.and_then(AppType::from_flag));
    }
    Ok(table)
}

/// The shard an app's info lies in: the low byte of the MurmurHash3 finalizer of its AppId.
pub fn shard(appid: u32) -> u8 {
    let mut h = appid;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    (h & 0xff) as u8
}

/// Where Steam may live in a home directory: the native client, the Debian package, Flatpak
/// and Snap – the places SteamDB's `SteamLocator.cs` looks.
pub fn steam_roots(home: &Path) -> Vec<PathBuf> {
    [
        ".local/share/Steam",
        ".steam/steam",
        ".steam/root",
        ".steam/debian-installation",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        "snap/steam/common/.local/share/Steam",
    ]
    .iter()
    .map(|dir| home.join(dir))
    .collect()
}

/// The contents of a regular file of at most `MAX_FILE` bytes. A FIFO, a device or a directory
/// in the place of the file is refused without waiting for it.
pub fn read_regular(path: &Path) -> Result<Vec<u8>, String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not a regular file".to_string());
    }
    if metadata.len() > MAX_FILE {
        return Err(format!("{} bytes, more than the limit", metadata.len()));
    }
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE + 1)
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    if data.len() as u64 > MAX_FILE {
        return Err("grew beyond the limit while it was read".to_string());
    }
    Ok(data)
}

/// The app info file of `appid` under a Steam directory, and whether it is a shard.
fn info_file(root: &Path, appid: u32) -> Option<(PathBuf, bool)> {
    let shards = root.join("appcache/appinfo");
    if let Ok(entries) = fs::read_dir(&shards) {
        let wanted = shard(appid);
        for entry in entries.flatten() {
            let name = entry.file_name();
            let index = name
                .to_str()
                .and_then(|name| name.strip_prefix("appinfo_")?.strip_suffix(".vdf"))
                .filter(|hex| hex.len() == 2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            if index == Some(wanted) {
                return Some((entry.path(), true));
            }
        }
    }
    let single = root.join("appcache/appinfo.vdf");
    single.exists().then_some((single, false))
}

/// What a file held when it was last read.
struct Cached {
    modified: Option<SystemTime>,
    len: u64,
    table: Option<Table>,
}

#[derive(Default)]
struct State {
    homes: HashMap<u32, PathBuf>,
    files: HashMap<PathBuf, Cached>,
    /// What was logged already, so that every oddity is told once.
    logged: HashSet<String>,
}

type Homes = Box<dyn Fn(u32) -> Option<PathBuf> + Send + Sync>;

/// The types of Steam apps, as the app info caches of the users say, read when needed and kept.
pub struct SteamApps {
    homes: Homes,
    state: Mutex<State>,
}

impl SteamApps {
    /// Home directories from the user database.
    pub fn new() -> SteamApps {
        SteamApps::with_homes(|uid| crate::user::lookup(uid).map(|user| user.home))
    }

    /// Home directories from `homes`, for tests.
    pub fn with_homes(homes: impl Fn(u32) -> Option<PathBuf> + Send + Sync + 'static) -> SteamApps {
        SteamApps {
            homes: Box::new(homes),
            state: Mutex::new(State::default()),
        }
    }

    /// Knows no Steam directory: every app is a game.
    #[cfg(test)]
    pub fn none() -> SteamApps {
        SteamApps::with_homes(|_| None)
    }

    /// What Steam calls `appid` if it is no game, in the Steam directory of `uid`. None: a game,
    /// or nothing to tell from.
    pub fn app_type(&self, uid: u32, appid: &str) -> Option<AppType> {
        let id: u32 = appid.parse().ok()?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = match state.homes.get(&uid) {
            Some(home) => home.clone(),
            None => {
                let home = (self.homes)(uid)?;
                state.homes.insert(uid, home.clone());
                home
            }
        };
        let Some((path, is_shard)) = steam_roots(&home)
            .iter()
            .find_map(|root| info_file(root, id))
        else {
            once(&mut state, format!("no app info of uid {uid}"), || {
                format!(
                    "no Steam app info cache under {}: Steam apps of uid {uid} count as games",
                    home.display()
                )
            });
            return None;
        };
        let metadata = fs::metadata(&path).ok();
        let modified = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok());
        let len = metadata.as_ref().map_or(0, |metadata| metadata.len());
        let fresh = state
            .files
            .get(&path)
            .is_some_and(|read| read.modified == modified && read.len == len && modified.is_some());
        if !fresh {
            let table = read_regular(&path).and_then(|data| {
                if is_shard {
                    parse_shard(&data)
                } else {
                    parse(&data)
                }
            });
            let table = match table {
                Ok(table) => Some(table),
                Err(error) => {
                    let what = format!("{} {modified:?} {len}", path.display());
                    once(&mut state, what, || {
                        format!(
                            "{} cannot be read ({error}): the Steam apps in it count as games",
                            path.display()
                        )
                    });
                    None
                }
            };
            state.files.insert(
                path.clone(),
                Cached {
                    modified,
                    len,
                    table,
                },
            );
        }
        let found = state.files.get(&path)?.table.as_ref()?.get(id);
        match found {
            Some(found) => found,
            None => {
                once(
                    &mut state,
                    format!("missing {appid} {}", path.display()),
                    || {
                        format!(
                            "Steam app {appid} is not in {}: it counts as a game",
                            path.display()
                        )
                    },
                );
                None
            }
        }
    }
}

/// Log `message` at debug level unless `what` was logged before.
fn once(state: &mut State, what: String, message: impl FnOnce() -> String) {
    if state.logged.insert(what) {
        crate::log::debug(message);
    }
}

#[cfg(test)]
pub mod fixture {
    //! App info files as Steam writes them, made up for tests.

    /// One app: AppId and the value of `common/type` (None: no such key).
    pub type App<'a> = (u32, Option<&'a str>);

    fn kv_key(out: &mut Vec<u8>, key: &str, strings: &mut Option<Vec<String>>) {
        match strings {
            Some(strings) => {
                let index = match strings.iter().position(|known| known == key) {
                    Some(index) => index,
                    None => {
                        strings.push(key.to_string());
                        strings.len() - 1
                    }
                };
                out.extend((index as u32).to_le_bytes());
            }
            None => {
                out.extend(key.as_bytes());
                out.push(0);
            }
        }
    }

    /// The binary KeyValues of one app, with a few other keys around the type.
    pub fn blob(appid: u32, kind: Option<&str>, strings: &mut Option<Vec<String>>) -> Vec<u8> {
        let mut out = Vec::new();
        let object = |out: &mut Vec<u8>, key: &str, strings: &mut Option<Vec<String>>| {
            out.push(0);
            kv_key(out, key, strings);
        };
        let string =
            |out: &mut Vec<u8>, key: &str, value: &str, strings: &mut Option<Vec<String>>| {
                out.push(1);
                kv_key(out, key, strings);
                out.extend(value.as_bytes());
                out.push(0);
            };
        object(&mut out, "appinfo", strings);
        out.push(2);
        kv_key(&mut out, "appid", strings);
        out.extend(appid.to_le_bytes());
        // a "type" outside common must not count
        object(&mut out, "extended", strings);
        string(&mut out, "type", "Tool", strings);
        out.push(8);
        object(&mut out, "common", strings);
        string(&mut out, "name", &format!("App {appid}"), strings);
        out.push(7);
        kv_key(&mut out, "gameid", strings);
        out.extend(u64::from(appid).to_le_bytes());
        if let Some(kind) = kind {
            string(&mut out, "type", kind, strings);
        }
        out.push(8); // common
        out.push(8); // appinfo
        out.push(8); // root
        out
    }

    /// `appinfo.vdf` of version 39, 40 or 41.
    pub fn single(version: u8, apps: &[App]) -> Vec<u8> {
        let mut strings = (version >= 41).then(Vec::new);
        let mut body = Vec::new();
        for (appid, kind) in apps {
            let blob = blob(*appid, *kind, &mut strings);
            let mut entry = Vec::new();
            entry.extend(2u32.to_le_bytes()); // info state
            entry.extend(1_700_000_000u32.to_le_bytes()); // last updated
            entry.extend(0u64.to_le_bytes()); // PICS token
            entry.extend([0xaa; 20]); // SHA-1
            entry.extend(12345u32.to_le_bytes()); // change number
            if version >= 40 {
                entry.extend([0xbb; 20]); // SHA-1 of the binary data
            }
            entry.extend(blob);
            body.extend(appid.to_le_bytes());
            body.extend((entry.len() as u32).to_le_bytes());
            body.extend(entry);
        }
        body.extend(0u32.to_le_bytes());
        let mut out = Vec::new();
        out.extend((0x0756_4400u32 | u32::from(version)).to_le_bytes());
        out.extend(1u32.to_le_bytes()); // universe
        if let Some(strings) = strings {
            let offset = out.len() + 8 + body.len();
            out.extend((offset as i64).to_le_bytes());
            out.extend(body);
            out.extend((strings.len() as u32).to_le_bytes());
            for string in strings {
                out.extend(string.as_bytes());
                out.push(0);
            }
        } else {
            out.extend(body);
        }
        out
    }

    /// A shard file of version 42 with these apps and their type flags.
    pub fn shard(index: u8, apps: &[(u32, u32)]) -> Vec<u8> {
        let mut table = Vec::new();
        for (appid, flag) in apps {
            let mut summary = Vec::new();
            summary.extend(12345u32.to_le_bytes()); // change number
            summary.extend(1_700_000_000u32.to_le_bytes()); // last updated
            summary.extend(0u64.to_le_bytes()); // PICS token
            summary.push(0); // prerelease
            summary.extend([0xaa; 20]); // SHA-1
            summary.extend(flag.to_le_bytes()); // type
            summary.extend(0u32.to_le_bytes()); // parent
            summary.push(0); // exfgls
            summary.extend(0u32.to_le_bytes()); // additional content
            summary.extend([0; 13]); // release states
            summary.push(0); // countries
            table.extend(appid.to_le_bytes());
            table.extend(0u32.to_le_bytes()); // data offset
            table.extend(0u32.to_le_bytes()); // data size
            table.extend((summary.len() as u32).to_le_bytes());
            table.extend(summary);
        }
        let mut out = Vec::new();
        out.extend(0x0756_442au32.to_le_bytes());
        out.extend(1u32.to_le_bytes()); // universe
        out.extend(u32::from(index).to_le_bytes());
        out.extend(256u32.to_le_bytes()); // shard count
        out.extend((apps.len() as u32).to_le_bytes());
        out.extend((table.len() as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes()); // string count
        out.extend(0u32.to_le_bytes()); // string table size
        out.extend(0u32.to_le_bytes()); // data size
        out.extend(0u32.to_le_bytes()); // CRC of index and strings
        out.extend(0u32.to_le_bytes()); // CRC of the header
        out.extend(table);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{shard as shard_file, single};
    use super::*;
    use crate::testutil::TempDir;
    use std::fs::File;

    /// The apps Steam's cache holds on a real machine, by the type it gives them (November 2026).
    const APPS: [(u32, Option<&str>); 8] = [
        (431960, Some("Application")), // Wallpaper Engine
        (993090, Some("Application")), // Lossless Scaling
        (250820, Some("Tool")),        // SteamVR
        (1493710, Some("Tool")),       // Proton Experimental
        (1942280, Some("Game")),       // Brotato
        (10, Some("game")),            // Counter-Strike: Steam writes it in lower case
        (3493540, Some("Demo")),
        (228980, None),
    ];

    fn expected(appid: u32) -> Option<Option<AppType>> {
        APPS.iter()
            .find(|(id, _)| *id == appid)
            .map(|(_, kind)| kind.and_then(AppType::from_text))
    }

    #[test]
    fn every_version_of_the_single_file_is_read() {
        for version in [39, 40, 41] {
            let table = parse(&single(version, &APPS)).unwrap();
            assert_eq!(table.len(), APPS.len(), "version {version}");
            for (appid, _) in APPS {
                assert_eq!(
                    table.get(appid),
                    expected(appid),
                    "version {version}, {appid}"
                );
            }
            assert_eq!(table.get(4), None);
        }
    }

    #[test]
    fn shard_files_carry_the_type_as_a_flag() {
        let table = parse_shard(&shard_file(
            7,
            &[(431960, 2), (250820, 4), (1942280, 1), (5, 8)],
        ))
        .unwrap();
        assert_eq!(table.get(431960), Some(Some(AppType::Application)));
        assert_eq!(table.get(250820), Some(Some(AppType::Tool)));
        assert_eq!(table.get(1942280), Some(None));
        assert_eq!(table.get(5), Some(None));
        assert_eq!(table.get(6), None);
        // the shard of an app, as SteamDB gives the formula
        assert_eq!(shard(0), 0);
        assert_ne!(shard(431960), shard(431961));
    }

    #[test]
    fn what_cannot_be_read_is_refused_and_never_taken_for_a_tool() {
        let good = single(41, &APPS);
        // other magic numbers, older and newer versions
        for magic in [0x0756_4426u32, 0x0756_442b, 0x0656_4424, 0x1234_5678] {
            let mut data = good.clone();
            data[..4].copy_from_slice(&magic.to_le_bytes());
            assert!(
                parse(&data).unwrap_err().contains("unknown format"),
                "{magic:#x}"
            );
        }
        assert!(parse(&shard_file(1, &[(1, 2)])).is_err());
        assert!(parse_shard(&good).is_err());
        // cut anywhere: an error or a table without a wrong answer
        for cut in 0..good.len() {
            if let Ok(table) = parse(&good[..cut]) {
                for (appid, _) in APPS {
                    assert!(table
                        .get(appid)
                        .is_none_or(|got| got == expected(appid).unwrap()));
                }
            }
        }
        // an entry whose blob is broken is a game, the others are still read
        let mut broken = single(40, &APPS);
        let at = broken.windows(7).position(|w| w == b"common\0").unwrap();
        broken[at - 1] = 0x42; // node type of "common"
        let table = parse(&broken).unwrap();
        assert_eq!(table.get(431960), Some(None));
        assert_eq!(table.get(993090), Some(Some(AppType::Application)));
    }

    #[test]
    fn the_cache_is_found_in_every_place_steam_lives_and_read_again_only_after_a_change() {
        for root in [
            ".local/share/Steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            ".steam/debian-installation",
        ] {
            let home = TempDir::new("steamapps");
            let cache = home.path().join(root).join("appcache");
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("appinfo.vdf"), single(41, &APPS)).unwrap();
            let dir = home.path().to_path_buf();
            let apps = SteamApps::with_homes(move |_| Some(dir.clone()));
            assert_eq!(
                apps.app_type(1000, "431960"),
                Some(AppType::Application),
                "{root}"
            );
            assert_eq!(apps.app_type(1000, "250820"), Some(AppType::Tool));
            assert_eq!(apps.app_type(1000, "1942280"), None);
            assert_eq!(apps.app_type(1000, "77"), None);
            assert_eq!(apps.app_type(1000, "not a number"), None);

            // kept while the file is unchanged: a different content with the same time and size
            // is not seen
            let path = cache.join("appinfo.vdf");
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let mut other = APPS;
            other[0].1 = Some("Applicatiox");
            let swapped = single(41, &other);
            assert_eq!(swapped.len(), single(41, &APPS).len());
            fs::write(&path, &swapped).unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            assert_eq!(apps.app_type(1000, "431960"), Some(AppType::Application));
            // read again when the time changes
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified + std::time::Duration::from_secs(5))
                .unwrap();
            assert_eq!(apps.app_type(1000, "431960"), None);
        }
    }

    #[test]
    fn shards_win_over_the_single_file_they_replace() {
        let home = TempDir::new("steamapps");
        let cache = home.path().join(".local/share/Steam/appcache");
        fs::create_dir_all(cache.join("appinfo")).unwrap();
        fs::write(
            cache.join("appinfo.vdf"),
            single(41, &[(431960, Some("Game"))]),
        )
        .unwrap();
        let index = shard(431960);
        // the hex digits in either case
        fs::write(
            cache.join(format!("appinfo/appinfo_{index:02X}.vdf")),
            shard_file(index, &[(431960, 2)]),
        )
        .unwrap();
        let dir = home.path().to_path_buf();
        let apps = SteamApps::with_homes(move |_| Some(dir.clone()));
        assert_eq!(apps.app_type(1000, "431960"), Some(AppType::Application));
        // an app whose shard file is missing falls back to the single file, if there is one
        let other = (1..).find(|id| shard(*id) != index).unwrap();
        assert_eq!(apps.app_type(1000, &other.to_string()), None);
    }

    #[test]
    fn a_fifo_or_a_directory_in_the_place_of_the_cache_is_no_reason_to_wait() {
        let home = TempDir::new("steamapps");
        let cache = home.path().join(".local/share/Steam/appcache");
        fs::create_dir_all(&cache).unwrap();
        let fifo = cache.join("appinfo.vdf");
        let path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid C string for the duration of the call
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let dir = home.path().to_path_buf();
        let apps = SteamApps::with_homes(move |_| Some(dir.clone()));
        assert_eq!(apps.app_type(1000, "431960"), None);
        assert!(read_regular(&fifo)
            .unwrap_err()
            .contains("not a regular file"));
        fs::remove_file(&fifo).unwrap();
        fs::create_dir(&fifo).unwrap();
        assert_eq!(apps.app_type(1000, "431960"), None);
        // no home, no Steam: games
        assert_eq!(SteamApps::none().app_type(1000, "431960"), None);
    }

    #[test]
    fn every_oddity_is_logged_once() {
        let home = TempDir::new("steamapps");
        let cache = home.path().join(".local/share/Steam/appcache");
        fs::create_dir_all(&cache).unwrap();
        let mut broken = single(41, &APPS);
        broken[0] = 0x99;
        fs::write(cache.join("appinfo.vdf"), &broken).unwrap();
        let dir = home.path().to_path_buf();
        let apps = SteamApps::with_homes(move |_| Some(dir.clone()));
        let logged = |apps: &SteamApps| apps.state.lock().unwrap().logged.clone();
        for _ in 0..3 {
            assert_eq!(apps.app_type(1000, "431960"), None);
            assert_eq!(apps.app_type(1000, "250820"), None);
        }
        let once = logged(&apps);
        assert_eq!(once.len(), 1, "{once:?}");
        // a readable file: an app missing from it is told once, the others not at all
        fs::write(cache.join("appinfo.vdf"), single(41, &APPS)).unwrap();
        File::options()
            .write(true)
            .open(cache.join("appinfo.vdf"))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        for _ in 0..3 {
            assert_eq!(apps.app_type(1000, "431960"), Some(AppType::Application));
            assert_eq!(apps.app_type(1000, "77"), None);
        }
        assert_eq!(logged(&apps).len(), 2, "{:?}", logged(&apps));
    }
}
