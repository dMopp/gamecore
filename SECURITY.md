# Security Policy

GameCore's daemon runs as root and takes requests from every local user through its socket, so
security reports are taken seriously – and are welcome.

## Supported versions

GameCore is maintained by one person in their spare time. Security fixes are made for the
**latest release** only.

| Version        | Supported |
| -------------- | --------- |
| latest release | ✅ |
| older releases | ❌ |
| `main` branch  | best effort – fixed on `main` first |

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

Report them privately through GitHub:
[**Report a vulnerability**](https://github.com/dMopp/gamecore/security/advisories/new)
(*Security* tab → *Report a vulnerability*).

Please include:

- the GameCore version (`gamecore --version`),
- your distribution, its systemd version (`systemctl --version`) and how GameCore was installed
  (NixOS module, distribution package, built by hand),
- whether the unit is the shipped one (`systemctl cat gamecore`),
- steps to reproduce, and what an attacker gains,
- a proof of concept, if you have one.

### What happens next

- You get an acknowledgement within **7 days**.
- I assess the report and keep you updated in the advisory until it is resolved.
- If the report is accepted, the fix is released as a new version and a GitHub Security
  Advisory is published. You are credited unless you prefer not to be.
- If the report is declined, you get an explanation of why.

Please give me a reasonable amount of time to release a fix before you disclose the issue
publicly.

## Scope

What the daemon is allowed to do, who may ask it for what, and what the hardening of the unit
is and is not, is described in [docs/service.md](docs/service.md) under
[What the service is allowed to do](docs/service.md#what-the-service-is-allowed-to-do),
[Who may do what](docs/service.md#who-may-do-what) and [The socket](docs/service.md#the-socket). Reports are especially welcome for:

- **The socket** – a user who is neither root nor a member of `wheel` changing profiles or
  getting a command run; reading what the protocol says such a user does not get; a client that
  stalls or crashes the daemon.
- **Start and stop commands** – a command running as another user than the one who plays, or as
  root; injection into what is handed to `systemd-run` or the shell.
- **What the daemon reads from other users** – process names, command lines and environments in
  `/proc`, Steam's app manifests in home directories: anything an unprivileged user can put
  there that makes the daemon write, run or reveal something it should not (symlinks, path
  traversal, oversized or malformed input).
- **The daemon's own files** – `/run/gamecore` and `/var/lib/gamecore`: files readable or
  writable by the wrong user, state that survives when it should not.
- **The hardening of the unit** – a way around a restriction the documentation claims.

Out of scope, because it is how GameCore is meant to work:

- root, members of `wheel` and whoever may edit `/etc/gamecore/config.toml` can have commands
  run as any user who plays: start and stop commands are trusted configuration.
- Any local user can make GameCore apply a profile by starting a program it recognises as a
  game – recognition goes by the program's name and by Steam's launch line.
- The limits of the hardening that the documentation states itself.

Also out of scope:

- vulnerabilities in systemd, D-Bus, power-profiles-daemon, GameMode, GTK, libadwaita or other
  system packages – report them to their projects,
- attacks that require an attacker to already be root or a member of `wheel`.
