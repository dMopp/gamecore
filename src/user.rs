//! Look up a user by uid, to run a game's start/stop command as the user who plays it.

use std::ffi::{CStr, CString};
use std::path::PathBuf;

pub struct User {
    pub name: String,
    pub gid: libc::gid_t,
    pub home: PathBuf,
    /// Primary and supplementary groups.
    pub groups: Vec<libc::gid_t>,
    /// The login shell.
    pub shell: PathBuf,
}

impl User {
    /// Can the user log in at all? A user for a service or for building (Nix's `nixbld*`)
    /// has `nologin` or `false` for a shell; nobody plays as one.
    pub fn logs_in(&self) -> bool {
        !matches!(
            self.shell.file_name().and_then(|name| name.to_str()),
            Some("nologin" | "false")
        )
    }
}

pub fn lookup(uid: u32) -> Option<User> {
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: all pointers are valid for the call; the strings in `entry` point into `buffer`,
    // which outlives their use below.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    let name = unsafe { CStr::from_ptr(entry.pw_name) }.to_owned();
    let home = unsafe { CStr::from_ptr(entry.pw_dir) }
        .to_string_lossy()
        .into_owned();
    let shell = unsafe { CStr::from_ptr(entry.pw_shell) }
        .to_string_lossy()
        .into_owned();

    Some(User {
        groups: group_list(&name, entry.pw_gid),
        name: name.to_string_lossy().into_owned(),
        gid: entry.pw_gid,
        home: PathBuf::from(home),
        shell: PathBuf::from(shell),
    })
}

/// The id of the group `name`, if the system has such a group.
pub fn group_gid(name: &str) -> Option<libc::gid_t> {
    let name = CString::new(name).ok()?;
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    loop {
        let mut entry: libc::group = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::group = std::ptr::null_mut();
        // SAFETY: all pointers are valid for the call; only `gr_gid` of `entry` is used, which
        // does not point into `buffer`.
        let rc = unsafe {
            libc::getgrnam_r(
                name.as_ptr(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut result,
            )
        };
        // a group with very many members needs more room than the first guess
        if rc == libc::ERANGE && buffer.len() < 4 * 1024 * 1024 {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        return (rc == 0 && !result.is_null()).then_some(entry.gr_gid);
    }
}

fn group_list(name: &CString, gid: libc::gid_t) -> Vec<libc::gid_t> {
    let mut count: libc::c_int = 64;
    loop {
        let mut groups = vec![0 as libc::gid_t; count as usize];
        let capacity = count;
        // SAFETY: `groups` has room for `count` entries; getgrouplist writes at most that many.
        let rc = unsafe { libc::getgrouplist(name.as_ptr(), gid, groups.as_mut_ptr(), &mut count) };
        if rc >= 0 {
            groups.truncate(count as usize);
            return groups;
        }
        if count <= capacity {
            return vec![gid]; // failed without asking for more room
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_user_can_be_looked_up() {
        let uid = unsafe { libc::getuid() };
        // In a build sandbox the uid may have no passwd entry; then there is nothing to check
        if let Some(user) = lookup(uid) {
            assert!(!user.name.is_empty());
            assert!(user.groups.contains(&user.gid));
        }
        assert!(lookup(u32::MAX - 7).is_none());
    }

    #[test]
    fn a_user_with_nologin_or_false_for_a_shell_cannot_log_in() {
        let with = |shell: &str| User {
            name: "nixbld1".to_string(),
            gid: 30000,
            home: PathBuf::from("/var/empty"),
            groups: vec![30000],
            shell: PathBuf::from(shell),
        };
        assert!(!with("/run/current-system/sw/bin/nologin").logs_in());
        assert!(!with("/usr/sbin/nologin").logs_in());
        assert!(!with("/bin/false").logs_in());
        assert!(with("/bin/bash").logs_in());
        assert!(with("/run/current-system/sw/bin/fish").logs_in());
    }

    #[test]
    fn a_group_is_found_by_name() {
        // every system has root's group; in a build sandbox it may be the only one
        assert_eq!(group_gid("root"), Some(0));
        assert_eq!(group_gid("no-such-group-in-gamecore-tests"), None);
        assert_eq!(group_gid("with\0nul"), None);
    }
}
