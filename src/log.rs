//! Plain messages for the journal. Under systemd a line carries its syslog level as a prefix,
//! so `journalctl -p warning` finds the warnings; in a terminal it reads "warning: …".
//!
//! Three levels: information (what the daemon did), warning (what it could not do), and
//! debug, which is off unless asked for (`gamecore run --verbose`) and says why it did
//! something. Debug messages are built only when they are wanted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
enum Level {
    Info,
    Warning,
    Debug,
}

static VERBOSE: AtomicBool = AtomicBool::new(false);

fn under_systemd() -> bool {
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    *JOURNAL.get_or_init(|| std::env::var_os("JOURNAL_STREAM").is_some())
}

/// Switch the debug messages on or off.
pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

pub fn info(message: impl AsRef<str>) {
    #[cfg(test)]
    keep(message.as_ref());
    println!("{}", render(Level::Info, message.as_ref(), under_systemd()));
}

#[cfg(test)]
thread_local! {
    static KEPT: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn keep(message: &str) {
    KEPT.with(|kept| {
        if let Some(kept) = kept.borrow_mut().as_mut() {
            kept.push(message.to_string());
        }
    });
}

/// For tests: run `f` and return with its result the information it logged on this thread.
#[cfg(test)]
pub fn kept<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    KEPT.with(|kept| *kept.borrow_mut() = Some(Vec::new()));
    let result = f();
    let lines = KEPT.with(|kept| kept.borrow_mut().take().unwrap_or_default());
    (result, lines)
}

pub fn warn(message: impl AsRef<str>) {
    eprintln!(
        "{}",
        render(Level::Warning, message.as_ref(), under_systemd())
    );
}

/// A message for someone hunting a problem. `message` is only called when debug is on.
pub fn debug(message: impl FnOnce() -> String) {
    if VERBOSE.load(Ordering::Relaxed) {
        eprintln!("{}", render(Level::Debug, &message(), under_systemd()));
    }
}

/// The text to print. The journal takes every line as a message of its own and reads the level
/// from its start, so each line of a message gets the prefix. In a terminal the level is named
/// once and the following lines are indented below the text.
fn render(level: Level, message: &str, journal: bool) -> String {
    let (prefix, word) = match level {
        // the journal files a line without a prefix as information
        Level::Info => ("", ""),
        Level::Warning => ("<4>", "warning: "),
        Level::Debug => ("<7>", "debug: "),
    };
    let mut out = String::new();
    for (number, line) in message.lines().enumerate() {
        if number > 0 {
            out.push('\n');
        }
        if journal {
            out.push_str(prefix);
        } else if number == 0 {
            out.push_str(word);
        } else {
            out.push_str(&" ".repeat(word.len()));
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_a_warning_carries_the_level_in_the_journal() {
        let message = "reload failed, keeping the previous configuration: c.toml:\nline 3: unknown key\nline 9: bad pattern";
        assert_eq!(
            render(Level::Warning, message, true),
            "<4>reload failed, keeping the previous configuration: c.toml:\n<4>line 3: unknown key\n<4>line 9: bad pattern"
        );
        assert_eq!(render(Level::Warning, "one line", true), "<4>one line");
    }

    #[test]
    fn in_a_terminal_the_level_is_named_once() {
        assert_eq!(
            render(Level::Warning, "first\nsecond", false),
            "warning: first\n         second"
        );
        assert_eq!(render(Level::Debug, "why", false), "debug: why");
    }

    #[test]
    fn information_has_no_prefix_and_debug_its_own_level() {
        assert_eq!(render(Level::Info, "a\nb", true), "a\nb");
        assert_eq!(render(Level::Info, "a\nb", false), "a\nb");
        assert_eq!(render(Level::Debug, "a\nb", true), "<7>a\n<7>b");
    }
}
