//! GameCore's window: what the daemon is doing, the hardware it found, the profiles.

mod editor;
mod window;

use std::path::PathBuf;

use adw::prelude::*;
use gamecore_ui::backend::Source;
use gtk::glib;

/// Also the name of the desktop file. The preview of the next design has an id of its own,
/// so that it runs beside the installed window instead of handing over to it.
#[cfg(not(feature = "preview"))]
pub const APP_ID: &str = "io.github.dmopp.GameCore";
#[cfg(feature = "preview")]
pub const APP_ID: &str = "io.github.dmopp.GameCore.Preview";

/// The name of the icon, the same for the preview.
pub const ICON: &str = "io.github.dmopp.GameCore";

/// The title of the window, which tells the preview apart.
#[cfg(not(feature = "preview"))]
pub const TITLE: &str = "GameCore";
#[cfg(feature = "preview")]
pub const TITLE: &str = "GameCore (preview)";

const USAGE: &str = "GameCore - the window for the gamecore daemon

Usage:
  gamecore-ui [--socket PATH] [--config FILE]

  --socket PATH   the daemon's socket instead of /run/gamecore/gamecore.sock
  --config FILE   for a daemon without socket: show the profiles of FILE instead of
                  /etc/gamecore/config.toml
  --version       print the version

A daemon that has no socket yet is asked through the 'gamecore' program on PATH.";

#[derive(Debug, Default, PartialEq)]
struct Options {
    socket: Option<PathBuf>,
    config: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
enum Parsed {
    Run(Options),
    /// Print this and leave.
    Print(String),
}

fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                let path = args.next().ok_or("--socket needs a path")?;
                options.socket = Some(PathBuf::from(path));
            }
            "--config" => {
                let file = args.next().ok_or("--config needs a file")?;
                options.config = Some(PathBuf::from(file));
            }
            "--help" | "-h" => return Ok(Parsed::Print(USAGE.to_string())),
            "--version" | "-V" => {
                return Ok(Parsed::Print(format!(
                    "gamecore-ui {}",
                    env!("CARGO_PKG_VERSION")
                )))
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(Parsed::Run(options))
}

/// Draw with the processor unless the user says otherwise: the window stands still nearly all
/// the time, and the graphics driver alone takes about 270 MB beside the game. Measured, its
/// pages change as smoothly and for less computing time (docs/performance.md).
fn choose_renderer() {
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
}

fn main() -> glib::ExitCode {
    // first of all: no other thread runs yet that could read the environment
    choose_renderer();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse(&args) {
        Ok(Parsed::Run(options)) => options,
        Ok(Parsed::Print(text)) => {
            println!("{text}");
            return glib::ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("gamecore-ui: {error}\n\n{USAGE}");
            return glib::ExitCode::from(2);
        }
    };
    let mut source = Source::default();
    if let Some(config) = options.config {
        source.config_path = config;
    }
    if let Some(socket) = options.socket {
        source.socket = socket;
    }
    // For the smoke test: one line on stdout for every state the window has shown.
    let trace = std::env::var_os("GAMECORE_UI_TRACE").is_some();

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |app| match app.active_window() {
        Some(window) => window.present(),
        None => window::open(app, source.clone(), trace),
    });
    app.set_accels_for_action("window.close", &["<Ctrl>q", "<Ctrl>w"]);
    for (action, keys) in [
        ("win.new-game", "<Ctrl>n"),
        ("win.new-regex", "<Ctrl><Shift>n"),
        ("win.import", "<Ctrl>i"),
        ("win.export", "<Ctrl>e"),
    ] {
        app.set_accels_for_action(action, &[keys]);
    }
    for (key, page) in [
        ("1", "overview"),
        ("2", "profiles"),
        ("3", "hardware"),
        ("4", "advice"),
        #[cfg(feature = "measure")]
        ("5", "benchmark"),
    ] {
        app.set_accels_for_action(&format!("win.page('{page}')"), &[&format!("<Alt>{key}")]);
    }
    // the arguments are ours, GTK gets none
    app.run_with_args::<&str>(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn no_argument_means_the_standard_places() {
        assert_eq!(parse(&[]), Ok(Parsed::Run(Options::default())));
    }

    #[test]
    fn the_configuration_file_can_be_named() {
        assert_eq!(
            parse(&args(&["--config", "/tmp/x.toml"])),
            Ok(Parsed::Run(Options {
                config: Some(PathBuf::from("/tmp/x.toml")),
                socket: None,
            }))
        );
        assert!(parse(&args(&["--config"])).is_err());
        assert_eq!(
            parse(&args(&["--socket", "/tmp/gc/gamecore.sock"])),
            Ok(Parsed::Run(Options {
                config: None,
                socket: Some(PathBuf::from("/tmp/gc/gamecore.sock")),
            }))
        );
    }

    #[test]
    fn an_unknown_argument_is_refused() {
        assert_eq!(
            parse(&args(&["--frobnicate"])),
            Err("unknown argument '--frobnicate'".to_string())
        );
    }
}
