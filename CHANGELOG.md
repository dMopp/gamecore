# Changelog

All notable changes to GameCore are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/) – while the version is `0.x`, a minor release may
change behaviour, the configuration format (`version` in the file) and the socket protocol
(`protocol` in `hello`).

Pull requests add their entry under **Unreleased**.

## [Unreleased]

### Added

- **The window:** the card of a running game has a button that saves the settings the game
  has right now as a game profile of its own (“Save as game profile”; “Override” for a
  declarative one, “Edit” for one of your own). It opens the editor filled in; settings that
  do nothing on this machine are left to be inherited.
- **The window:** says whether the list of known non-games of the wine template is in use
  (active, partly, not in use), which running programs it takes out or makes a game and by
  which profile, and links to where the README explains the list.
- **`gamecore scan --all`:** also every program of a regular user, by the name a game profile
  would use for it – names only, never a command line.
- **The socket:** `profiles.list` marks a regex profile taken unchanged from a template with
  `template` and names the profiles of every built-in template under `templates`.

### Changed

- **The window:** a regex profile takes one line, a long list said by how many names and
  patterns it holds; the whole pattern is shown when its card is opened, in a box that
  scrolls. The editor takes patterns of many lines (as the lists of the wine template are
  written) in a text box that keeps their line breaks and indentation.
- **The window:** every problem it shows – the service not running or not answering, profiles
  that cannot be changed, a configuration that is not valid, a setting without effect,
  GameMode in use – comes with what to do and a link to its section of the new
  [troubleshooting page](docs/troubleshooting.md).

## [0.1.0-alpha.1] - 2026-11-29

First public version, a pre-release. It has run on one kind of machine – NixOS on an AMD
Ryzen 9 9950X3D; the README says what was tested where.

### Added

- **The daemon** (`gamecore run`, a hardened systemd service): notices running games and
  applies a profile per game, and puts every setting back when the last game that wanted it
  ends. Steam games are recognised by the AppId Steam starts them with, everything else by
  program name.
- **Settings a profile can change:** `x3d_mode` (cache or frequency mode of AMD X3D processors
  with two CCDs), `disable_split_lock` (`kernel.split_lock_mitigate`), `power_profile`
  (`performance`, `balanced` or `power-saver` through power-profiles-daemon; without it the CPU
  governor, for `performance` only), and `start` / `stop` commands that run as the playing user in a unit of their own.
- **Three kinds of profile** – general, regex, game – laid over each other field by field;
  several games at once are combined.
- **Hardware detection** (`gamecore hardware`): which setting is applicable, without effect or
  not applicable on this machine, and why. A setting without effect is not written;
  `force_settings` overrules that.
- **A template for Wine and Proton games outside Steam** (`gamecore template wine`), with lists
  of launchers and helpers that are no games and where those lists come from.
- **Two layers of configuration:** the declarative `/etc/gamecore/config.toml` and the daemon's
  own `/var/lib/gamecore/profiles.toml` for profiles made while it runs. Reload without a
  restart; a running game continues under its new profile.
- **A socket** (`/run/gamecore/gamecore.sock`, JSON-RPC 2.0, protocol version 2, described in
  `docs/protocol.md`):
  everyone may read, root and members of `wheel` – or of the group `write_group` names – may
  change profiles. `gamecore call` speaks it from the command line.
- **`gamecore status`, `scan`, `check`**: what the daemon does and why, what is running and
  which rule decided, whether a configuration is valid and fits the machine.
- **Feral GameMode is noticed:** while a game is registered with it, GameCore changes no
  setting and says so.
- **Restart and crash handling:** a restarted daemon takes running games over without running
  their start commands again; settings are restored after a crash; `Type=notify` with watchdog.
- **The window** (`gamecore-ui`, GTK 4 / libadwaita): running games and what GameCore did,
  profiles of both layers with create, edit, duplicate, delete, import and export, a regex
  editor with a live preview of matching programs, the hardware page.
- **NixOS module and flake** (`services.gamecore`), a plain unit file for other distributions
  (`data/gamecore.service`), and packages for Arch-, Fedora- and Debian-based systems.

[Unreleased]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.1...HEAD
[0.1.0-alpha.1]: https://github.com/dMopp/gamecore/releases/tag/v0.1.0-alpha.1
