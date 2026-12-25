use super::*;
use crate::testutil::TempDir;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

fn wow(exe: &str) -> Process {
    Process {
        env: BTreeMap::from([("HOME".to_string(), "/nonexistent".to_string())]),
        exe: PathBuf::from(exe),
        comm: "Wow.exe".to_string(),
        cmdline: vec!["C:\\Program Files (x86)\\World of Warcraft\\_retail_\\Wow.exe".to_string()],
    }
}

#[test]
fn the_file_is_the_one_mangohud_picks() {
    // only processes with MangoHud's library mapped, or all when none can be told
    let dir = TempDir::new("reload-maps");
    for (pid, maps) in [
        (10, "7f0 r-xp /usr/lib/libMangoHud.so\n"),
        (11, "7f0 r-xp /usr/lib/libc.so\n"),
    ] {
        fs::create_dir_all(dir.path().join(pid.to_string())).unwrap();
        fs::write(dir.path().join(pid.to_string()).join("maps"), maps).unwrap();
    }
    assert_eq!(with_mangohud(dir.path(), &[10, 11]), [10]);
    assert_eq!(with_mangohud(dir.path(), &[11, 12]), [11, 12]);
    drop(dir);

    let dir = TempDir::new("reload-pick");
    let (root, home) = (dir.path().join("root"), dir.path().join("home"));
    let config = home.join(".config/MangoHud");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(root.join("etc")).unwrap();
    let mut process = wow("/usr/lib/wine/wine64-preloader");
    process.env.insert(
        "XDG_CONFIG_HOME".to_string(),
        home.join(".config").display().to_string(),
    );
    // nothing there
    assert!(file_read(&process, &root, &home, &config, None)
        .unwrap_err()
        .contains("reads no file"));
    // the user's file; then /etc's, which MangoHud takes first; then one of the program and
    // one of the Wine program
    fs::write(config.join("MangoHud.conf"), "fps\n").unwrap();
    assert_eq!(
        file_read(&process, &root, &home, &config, None),
        Ok(config.join("MangoHud.conf"))
    );
    fs::write(root.join("etc/MangoHud.conf"), "fps\n").unwrap();
    assert_eq!(
        file_read(&process, &root, &home, &config, None),
        Ok(root.join("etc/MangoHud.conf"))
    );
    fs::write(config.join("wine64-preloader.conf"), "fps\n").unwrap();
    assert_eq!(
        file_read(&process, &root, &home, &config, None),
        Ok(config.join("wine64-preloader.conf"))
    );
    fs::write(config.join("wine-Wow.conf"), "fps\n").unwrap();
    assert_eq!(
        file_read(&process, &root, &home, &config, None),
        Ok(config.join("wine-Wow.conf"))
    );
    // the name from the command line when comm is cut short
    let mut long = wow("/usr/lib/wine/wine64-preloader");
    long.comm = "WowClassic-Long".to_string();
    assert_eq!(long.wine_name().as_deref(), Some("Wow"));
    assert_eq!(wow("/usr/bin/vkcube").wine_name(), None);

    // MANGOHUD_CONFIGFILE alone counts; MANGOHUD_CONFIG without read_cfg means no file at all
    let own = dir.path().join("own.conf");
    fs::write(&own, "fps\n").unwrap();
    process
        .env
        .insert("MANGOHUD_CONFIGFILE".to_string(), own.display().to_string());
    assert_eq!(
        file_read(&process, &root, &home, &config, None),
        Ok(own.clone())
    );
    process
        .env
        .insert("MANGOHUD_CONFIG".to_string(), "fps,no_display".to_string());
    assert!(file_read(&process, &root, &home, &config, None)
        .unwrap_err()
        .contains("MANGOHUD_CONFIG"));
    process
        .env
        .insert("MANGOHUD_CONFIG".to_string(), "read_cfg,fps".to_string());
    assert_eq!(file_read(&process, &root, &home, &config, None), Ok(own));
}

#[test]
fn a_game_in_flatpak_steam_reads_its_own_file_or_the_host_s() {
    let dir = TempDir::new("reload-flatpak");
    let (root, home) = (dir.path().join("root"), dir.path().join("home"));
    let host = home.join(".config/MangoHud");
    let steam = Steam {
        user: false,
        extension: None,
        shares_config: true,
        persists_home: true,
        app_dir: home.join(".var/app/com.valvesoftware.Steam"),
    };
    fs::create_dir_all(steam.own_config_dir()).unwrap();
    fs::write(steam.own_config_dir().join("MangoHud.conf"), "fps\n").unwrap();
    let mut process = wow("/usr/lib/wine/wine64-preloader");
    process.env = BTreeMap::from([
        ("FLATPAK_ID".to_string(), flatpak::STEAM.to_string()),
        (
            "XDG_CONFIG_HOME".to_string(),
            steam.app_dir.join("config").display().to_string(),
        ),
    ]);
    assert_eq!(
        file_read(&process, &root, &home, &host, Some(&steam)),
        Ok(steam.own_config_dir().join("MangoHud.conf"))
    );
    // with the host's folder there, it gets that one instead
    fs::create_dir_all(&host).unwrap();
    fs::write(host.join("MangoHud.conf"), "fps\n").unwrap();
    assert_eq!(
        file_read(&process, &root, &home, &host, Some(&steam)),
        Ok(host.join("MangoHud.conf"))
    );
}

/// The inotify events a change of `file` raises, as MangoHud's notifier watches it.
fn events_of(file: &Path, change: impl FnOnce()) -> u32 {
    // SAFETY: inotify(7) calls on a descriptor of this test, a buffer on its stack.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK);
        assert!(fd >= 0);
        let path = std::ffi::CString::new(file.as_os_str().as_encoded_bytes()).unwrap();
        let watch = libc::inotify_add_watch(
            fd,
            path.as_ptr(),
            libc::IN_MODIFY | libc::IN_DELETE_SELF | libc::IN_ATTRIB,
        );
        assert!(watch >= 0);
        change();
        let mut buffer = [0u8; 4096];
        let read = libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len());
        let mut mask = 0;
        let mut at = 0usize;
        while read > 0 && at < read as usize {
            let event = buffer
                .as_ptr()
                .add(at)
                .cast::<libc::inotify_event>()
                .read_unaligned();
            mask |= event.mask;
            at += std::mem::size_of::<libc::inotify_event>() + event.len as usize;
        }
        libc::close(fd);
        mask
    }
}

#[test]
fn a_reload_is_had_without_changing_the_file() {
    let dir = TempDir::new("reload-nudge");
    let file = dir.path().join("MangoHud.conf");
    let text = "# mine\nfps\noutput_folder=/home/alice/mangologs";
    fs::write(&file, text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&file).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mask = events_of(&file, || nudge(&file).unwrap());
    assert_ne!(
        mask & libc::IN_MODIFY,
        0,
        "MangoHud reloads on IN_MODIFY: {mask:#x}"
    );
    let after = fs::metadata(&file).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    assert_eq!(
        (
            after.ino(),
            after.mode(),
            after.uid(),
            after.modified().unwrap()
        ),
        (
            before.ino(),
            before.mode(),
            before.uid(),
            before.modified().unwrap()
        ),
        "the same file, its times too"
    );

    // the way for a file that is only writable: its own bytes once more; empty too
    let mask = events_of(&file, || rewrite(&file).unwrap());
    assert_ne!(mask & libc::IN_MODIFY, 0, "{mask:#x}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    assert_eq!(fs::metadata(&file).unwrap().ino(), before.ino());
    fs::write(&file, "").unwrap();
    for change in [nudge, rewrite] {
        let mask = events_of(&file, || change(&file).unwrap());
        assert_ne!(mask & libc::IN_MODIFY, 0, "{mask:#x}");
        assert_eq!(fs::read(&file).unwrap(), b"");
    }

    // a plain touch (both times) is no modification: MangoHud would not reload
    let mask = events_of(&file, || {
        let now = std::time::SystemTime::now();
        fs::File::open(&file)
            .unwrap()
            .set_times(fs::FileTimes::new().set_accessed(now).set_modified(now))
            .unwrap()
    });
    assert_eq!(mask & libc::IN_MODIFY, 0, "{mask:#x}");
    assert_ne!(mask & libc::IN_ATTRIB, 0, "{mask:#x}");
}

#[test]
fn the_line_that_starts_the_log_is_taken_out_again_whatever_happens() {
    let dir = TempDir::new("reload-autostart");
    let file = dir.path().join("MangoHud.conf");
    let record = dir.path().join("state/gamecore/mangohud-autostart.json");
    let text = "fps\noutput_folder=/home/alice/mangologs"; // no newline at the end
    fs::write(&file, text).unwrap();
    let before = fs::metadata(&file).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(!starts_by_itself(text));

    let appended = Appended::plan(&file).unwrap();
    keep(&record, std::slice::from_ref(&appended)).unwrap();
    let mask = events_of(&file, || appended.apply().unwrap());
    assert_ne!(mask & libc::IN_MODIFY, 0);
    let now = fs::read_to_string(&file).unwrap();
    assert_eq!(now, format!("{text}\n{AUTOSTART}"));
    assert!(starts_by_itself(&now));
    // on record, so that a measurement killed meanwhile is undone by the next one
    let left = left_behind(&record);
    assert_eq!(left, [appended]);
    let mask = events_of(&file, || assert!(left[0].undo().unwrap()));
    assert_ne!(mask & libc::IN_MODIFY, 0, "cutting it back reloads too");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    let after = fs::metadata(&file).unwrap();
    assert_eq!(
        (after.ino(), after.mode(), after.modified().unwrap()),
        (before.ino(), before.mode(), before.modified().unwrap()),
        "the file as it was, its time too"
    );
    forget(&record, &left_behind(&record));
    assert!(left_behind(&record).is_empty());

    // changed by somebody meanwhile: left alone
    let appended = Appended::plan(&file).unwrap();
    appended.apply().unwrap();
    fs::write(&file, "fps\n").unwrap();
    assert!(!appended.undo().unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), "fps\n");

    // a file that starts the log by itself is not one to reload for stopping it
    assert!(starts_by_itself("fps\nautostart_log=5\n"));
    assert!(!starts_by_itself("fps\nautostart_log=0\n"));
}
