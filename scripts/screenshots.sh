#!/usr/bin/env bash
# Takes the pictures of the window in docs/window.md, one per page, without touching the system:
#
#   - a daemon in a dry run (it writes no setting) with config.example.toml,
#   - gamecore-ui in a headless sway.
#
# All of it runs in a sandbox (bubblewrap) in which the example configuration lies at
# /etc/gamecore/config.toml and the daemon's own files at their usual places, so the pictures
# show the paths a real installation has, and in a process namespace of its own, so the daemon
# sees no other program and nothing is left running afterwards. The hardware page shows the
# machine the script runs on.
#
#   scripts/screenshots.sh [OUTPUT_DIR]        (default: docs/images)
#
# GAMECORE and GAMECORE_UI name the programs (default: gamecore and gamecore-ui from PATH).
# Needs bwrap, sway, grim and gdbus, and the directories /etc/gamecore, /var/lib/gamecore and
# /run/gamecore to exist (they do where GameCore is installed). With Nix:
#
#   GAMECORE=$(nix build .#gamecore --no-link --print-out-paths)/bin/gamecore \
#   GAMECORE_UI=$(nix build .#gamecore-ui --no-link --print-out-paths)/bin/gamecore-ui \
#   nix shell nixpkgs#bubblewrap nixpkgs#sway nixpkgs#grim -c scripts/screenshots.sh
set -euo pipefail

bus_name=io.github.dmopp.GameCore
socket=/run/gamecore/gamecore.sock

if [ "${1:-}" != --inside ]; then
    repository=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
    out=${1:-$repository/docs/images}
    daemon=$(command -v "${GAMECORE:-gamecore}")
    ui=$(command -v "${GAMECORE_UI:-gamecore-ui}")
    mkdir -p "$out"
    out=$(cd "$out" && pwd)

    for directory in /etc/gamecore /var/lib/gamecore /run/gamecore; do
        [ -d "$directory" ] || {
            echo "$directory does not exist; the sandbox needs it as a mount point" >&2
            exit 1
        }
    done
    # The program is single-instance: a window that is open on the desktop would take over the
    # start, and nothing would appear in the headless compositor.
    if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$bus_name" | grep -q true; then
        echo "a GameCore window is open; close it first" >&2
        exit 1
    fi

    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    mkdir -p "$work/etc" "$work/state" "$work/run"
    mkdir -m 700 "$work/xdg"
    cp "$repository/config.example.toml" "$work/etc/config.toml"

    bwrap --dev-bind / / \
        --bind "$work/etc" /etc/gamecore \
        --bind "$work/state" /var/lib/gamecore \
        --bind "$work/run" /run/gamecore \
        --unshare-pid --proc /proc --die-with-parent \
        -- "$0" --inside "$out" "$daemon" "$ui" "$work"
    exit
fi

# --- inside the sandbox ---------------------------------------------------------------------
out=$2
daemon=$3
ui=$4
work=$5

wait_for() { # wait_for SOCKET LOG
    for _ in $(seq 100); do
        [ -S "$1" ] && return
        sleep 0.1
    done
    cat "$2" >&2
    exit 1
}

STATE_DIRECTORY=/var/lib/gamecore RUNTIME_DIRECTORY=/run/gamecore \
    "$daemon" run --dry-run --config /etc/gamecore/config.toml --socket "$socket" \
    >"$work/daemon.log" 2>&1 &
wait_for "$socket" "$work/daemon.log"

# GAMECORE_SHOT_GAME=1 adds what Wine makes of a Windows game: a process named after its .exe,
# for which the example configuration has a game profile. (bash, because it does not mind what
# it is called; the trailing ":" keeps it from turning into the sleep.) Off by default: a dry
# run writes nothing, so next to a game the overview compares what the daemon would have set
# with whatever the machine happens to be at, and reads "changed by something else".
if [ -n "${GAMECORE_SHOT_GAME:-}" ]; then
    (exec -a 'C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe' bash -c 'sleep 600; :') &
    sleep 5 # longer than poll_interval: the daemon has seen it
fi

# A runtime directory of its own, so that the headless compositor is not mistaken for the
# desktop's. The session bus stays the real one: the window asks it for light or dark, and the
# pages are switched over it.
: "${DBUS_SESSION_BUS_ADDRESS:=unix:path=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/bus}"
export DBUS_SESSION_BUS_ADDRESS
export XDG_RUNTIME_DIR=$work/xdg
unset WAYLAND_DISPLAY DISPLAY SWAYSOCK

cat >"$work/sway.conf" <<CONFIG
xwayland disable
output HEADLESS-1 mode 1000x1400
default_border none
CONFIG
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    sway --config "$work/sway.conf" >"$work/sway.log" 2>&1 &
wait_for "$XDG_RUNTIME_DIR/wayland-1" "$work/sway.log"
export WAYLAND_DISPLAY=wayland-1

"$ui" >"$work/ui.log" 2>&1 &
sleep 4 # the first answers of the daemon are in

# page NAME HEIGHT: switch to the page and keep the upper HEIGHT pixels of the picture
page() {
    gdbus call --session --dest "$bus_name" \
        --object-path /io/github/dmopp/GameCore/window/1 \
        --method org.gtk.Actions.Activate page "[<'$1'>]" "{}" >/dev/null
    sleep 1.5
    grim -g "0,0 1000x$2" "$out/$1.png"
    echo "$out/$1.png"
}
page overview "${GAMECORE_SHOT_OVERVIEW:-480}"
page profiles "${GAMECORE_SHOT_PROFILES:-1400}"
page hardware "${GAMECORE_SHOT_HARDWARE:-1010}"
# leaving ends the sandbox, and with it the daemon, the compositor and the window
