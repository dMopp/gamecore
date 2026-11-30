//! Run a profile's start/stop command.
//!
//! The command is trusted configuration. It runs through `/bin/sh -c` as the user who plays the
//! game, never as root, with the session variables of the game process so that things like
//! `notify-send` reach the right desktop.
//!
//! As a system service the daemon hands the command to systemd (`systemd-run`), which runs it as
//! a transient unit of its own. That keeps it out of the daemon's control group: a command that
//! is still running survives a restart of the service. Without systemd, or when the daemon is
//! not root, the command is started directly as a child.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{log, user};

/// Taken over from the game's environment when present.
const SESSION_VARS: [&str; 7] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
    "LANG",
    "PATH",
];

/// The part of a game's environment a command needs later. Nothing else is kept, so tokens and
/// the like from the game's environment never reach a file or another process.
pub fn session_env(game_env: &HashMap<String, String>) -> BTreeMap<String, String> {
    SESSION_VARS
        .iter()
        .filter_map(|name| Some((name.to_string(), game_env.get(*name)?.clone())))
        .collect()
}

pub struct Started {
    pub child: Child,
    /// True: `child` is only the `systemd-run` call; the command itself runs as its own unit.
    pub handed_over: bool,
}

/// Start `command` for the user `uid`. `description` names the unit in the journal.
pub fn spawn(
    command: &str,
    uid: u32,
    session: &BTreeMap<String, String>,
    vars: &[(&str, String)],
    description: &str,
) -> io::Result<Started> {
    // SAFETY: getuid/geteuid have no preconditions.
    let (own_uid, root) = unsafe { (libc::getuid(), libc::geteuid() == 0) };
    let user = if root {
        Some(
            user::lookup(uid)
                .ok_or_else(|| io::Error::other(format!("no passwd entry for uid {uid}")))?,
        )
    } else {
        None
    };

    if let Some(user) = user.as_ref().filter(|_| under_systemd()) {
        let env = environment(Some(user), uid, session, vars);
        let args = systemd_run_args(command, uid, &user.home, &env, description);
        match Command::new("systemd-run")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
        {
            Ok(child) => {
                return Ok(Started {
                    child,
                    handed_over: true,
                })
            }
            Err(error) => {
                static WARNED: AtomicBool = AtomicBool::new(false);
                if !WARNED.swap(true, Ordering::Relaxed) {
                    log::warn(format!(
                        "systemd-run cannot be started ({error}); start/stop commands run inside \
                         the service instead and end with it"
                    ));
                }
            }
        }
    }

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .process_group(0);
    // Only change identity when there is one to change to; root playing as root stays as it is
    let switch = user.filter(|_| uid != own_uid);
    if switch.is_some() {
        cmd.env_clear();
    }
    cmd.envs(environment(switch.as_ref(), uid, session, vars));
    if let Some(user) = switch {
        cmd.current_dir(&user.home);
        let (gid, groups) = (user.gid, user.groups);
        // SAFETY: the closure runs in the forked child before exec and only makes
        // async-signal-safe system calls on data prepared beforehand.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setgroups(groups.len(), groups.as_ptr()) != 0
                    || libc::setgid(gid) != 0
                    || libc::setuid(uid) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd.spawn().map(|child| Started {
        child,
        handed_over: false,
    })
}

/// Is systemd the service manager here? (What `sd_booted()` checks.)
pub fn under_systemd() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

/// The variables a command gets. With `user` they are its whole environment (it starts from an
/// empty one); without, they come on top of the daemon's own environment.
fn environment(
    user: Option<&user::User>,
    uid: u32,
    session: &BTreeMap<String, String>,
    vars: &[(&str, String)],
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut set = |name: &str, value: String| {
        env.insert(name.to_string(), value);
    };
    if let Some(user) = user {
        set("HOME", user.home.to_string_lossy().into_owned());
        set("USER", user.name.clone());
        set("LOGNAME", user.name.clone());
        set("PATH", default_path(Path::new("/")));
        set("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
        set(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path=/run/user/{uid}/bus"),
        );
    }
    for name in SESSION_VARS {
        if let Some(value) = session.get(name) {
            set(name, value.clone());
        }
    }
    for (name, value) in vars {
        set(name, value.clone());
    }
    env
}

/// Where NixOS keeps the programs of the system. Other distributions do not have it.
const NIXOS_BIN: &str = "run/current-system/sw/bin";

/// The `PATH` of a command whose game did not have one: the usual places, and in front of them
/// the one of NixOS on a machine that has it. `root`: the file system to look at.
///
/// A game normally has a `PATH`, the one of the player's session, and that is taken as it is
/// (`SESSION_VARS`); this is what is left when it cannot be read.
fn default_path(root: &Path) -> String {
    const USUAL: &str = "/usr/local/bin:/usr/bin:/bin";
    if root.join(NIXOS_BIN).is_dir() {
        format!("/{NIXOS_BIN}:{USUAL}")
    } else {
        USUAL.to_string()
    }
}

/// The variable the command text travels in on its way through systemd.
const COMMAND_VAR: &str = "GAMECORE_COMMAND";

/// The arguments for `systemd-run` that run `command` as a transient system unit of the user.
///
/// * `--uid` makes systemd switch to the user, with the user's groups.
/// * `--collect` removes the unit afterwards even when the command failed.
/// * The command text is not on the command line. systemd expands `$VAR` there by rules of its
///   own and turns `$$` into `$`; only systemd 254 and newer can be told not to. Instead the text
///   is a variable of the unit, and the command line is `/bin/sh -c '${GAMECORE_COMMAND}'`:
///   systemd replaces `${VAR}` by the exact value as one argument and does not look at the
///   inserted text again. That works the same in every version, so there is one way for all.
///
/// Every value is one argument of its own, so nothing here needs quoting.
pub fn systemd_run_args(
    command: &str,
    uid: u32,
    home: &Path,
    env: &BTreeMap<String, String>,
    description: &str,
) -> Vec<String> {
    let mut args = vec![
        "--quiet".to_string(),
        "--collect".to_string(),
        format!("--description={description}"),
        format!("--uid={uid}"),
        format!("--working-directory={}", home.display()),
    ];
    args.extend(
        env.iter()
            .map(|(name, value)| format!("--setenv={name}={value}")),
    );
    args.push(format!("--setenv={COMMAND_VAR}={command}"));
    args.extend(["--", "/bin/sh", "-c"].map(str::to_string));
    args.push(format!("${{{COMMAND_VAR}}}"));
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn player() -> user::User {
        user::User {
            name: "ada".to_string(),
            gid: 100,
            home: PathBuf::from("/home/ada"),
            groups: vec![100],
            shell: PathBuf::from("/bin/bash"),
        }
    }

    fn game_env() -> HashMap<String, String> {
        [
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("PATH", "/home/ada/bin:/usr/bin"),
            ("API_TOKEN", "do-not-pass-on"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
    }

    #[test]
    fn only_session_variables_are_kept_from_the_game() {
        let session = session_env(&game_env());
        assert_eq!(
            session.keys().collect::<Vec<_>>(),
            ["PATH", "WAYLAND_DISPLAY"]
        );
    }

    #[test]
    fn the_command_environment_is_the_users_session_plus_the_game_variables() {
        let session = session_env(&game_env());
        let vars = [("GAMECORE_EVENT", "start".to_string())];
        let env = environment(Some(&player()), 1000, &session, &vars);
        let get = |name: &str| env.get(name).map(String::as_str);
        assert_eq!(get("HOME"), Some("/home/ada"));
        assert_eq!(get("USER"), Some("ada"));
        assert_eq!(get("XDG_RUNTIME_DIR"), Some("/run/user/1000"));
        // the game's own value wins over the built-in default
        assert_eq!(get("PATH"), Some("/home/ada/bin:/usr/bin"));
        assert_eq!(get("WAYLAND_DISPLAY"), Some("wayland-1"));
        assert_eq!(get("GAMECORE_EVENT"), Some("start"));
        assert_eq!(get("API_TOKEN"), None);

        // without a change of user only the additions are set
        let own = environment(None, 1000, &session, &vars);
        assert_eq!(
            own.keys().collect::<Vec<_>>(),
            ["GAMECORE_EVENT", "PATH", "WAYLAND_DISPLAY"]
        );
    }

    #[test]
    fn the_default_path_names_the_nixos_directory_only_where_it_exists() {
        let dir = crate::testutil::TempDir::new("script-path");
        // any distribution: the usual places, nothing of NixOS
        assert_eq!(default_path(dir.path()), "/usr/local/bin:/usr/bin:/bin");
        // NixOS: its system programs first, as before
        std::fs::create_dir_all(dir.path().join("run/current-system/sw/bin")).unwrap();
        assert_eq!(
            default_path(dir.path()),
            "/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin"
        );
        // a file of that name is no directory to find programs in
        let odd = crate::testutil::TempDir::new("script-path-file");
        std::fs::create_dir_all(odd.path().join("run/current-system/sw")).unwrap();
        std::fs::write(odd.path().join("run/current-system/sw/bin"), "").unwrap();
        assert_eq!(default_path(odd.path()), "/usr/local/bin:/usr/bin:/bin");
    }

    #[test]
    fn a_game_without_a_path_gets_the_default_one_and_a_game_with_one_keeps_it() {
        let vars = [("GAMECORE_EVENT", "start".to_string())];
        let mut game = game_env();
        game.remove("PATH");
        let env = environment(Some(&player()), 1000, &session_env(&game), &vars);
        assert_eq!(env["PATH"], default_path(Path::new("/")));
        assert!(env["PATH"].ends_with("/usr/local/bin:/usr/bin:/bin"));
        // the path of the player's session is taken as it is, nothing is put in front of it
        let env = environment(Some(&player()), 1000, &session_env(&game_env()), &vars);
        assert_eq!(env["PATH"], "/home/ada/bin:/usr/bin");
    }

    #[test]
    fn systemd_run_gets_the_command_as_a_unit_of_the_playing_user() {
        let env: BTreeMap<String, String> = [
            ("GAMECORE_NAME", "Seven (Steam 7)"),
            ("WAYLAND_DISPLAY", "wayland-1"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
        let command = "notify-send \"$GAMECORE_NAME\" '100 %' && echo $$;\necho ${HOME}";
        let args = systemd_run_args(
            command,
            1000,
            Path::new("/home/ada"),
            &env,
            "GameCore start command: Seven (Steam 7)",
        );
        assert_eq!(
            args,
            [
                "--quiet",
                "--collect",
                "--description=GameCore start command: Seven (Steam 7)",
                "--uid=1000",
                "--working-directory=/home/ada",
                // a value with spaces stays one argument, no quoting involved
                "--setenv=GAMECORE_NAME=Seven (Steam 7)",
                "--setenv=WAYLAND_DISPLAY=wayland-1",
                // the command travels as a variable, exactly as configured …
                &format!("--setenv=GAMECORE_COMMAND={command}"),
                "--",
                "/bin/sh",
                "-c",
                // … and systemd puts it back in as the one argument of the shell
                "${GAMECORE_COMMAND}",
            ]
        );
    }

    #[test]
    fn nothing_of_the_command_is_left_for_systemd_to_expand() {
        let command = "echo $GAMECORE_EVENT ${GAMECORE_EVENT} $$ %h";
        let args = systemd_run_args(command, 1000, Path::new("/home/ada"), &BTreeMap::new(), "x");
        // every systemd version expands $VAR in the command line by rules of its own (and turns
        // $$ into $); only newer ones can be told not to. So the command line holds no text of
        // the command at all, and no option an older systemd-run does not know.
        let line = &args[args.iter().position(|arg| arg == "--").unwrap()..];
        assert_eq!(line, ["--", "/bin/sh", "-c", "${GAMECORE_COMMAND}"]);
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--expand-environment")));
    }
}
