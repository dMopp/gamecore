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
# The window gets a home of its own in the sandbox: it reads no theme, no Steam pictures and
# no settings of the user who runs the script, and writes nothing into that user's home.
# GAMECORE_SHOT_WIDTH and GAMECORE_SHOT_HEIGHT set the size of the screen (default 1600x1000).
#
# The pictures in docs/window.md come from one run at 1920x1080 (GAMECORE_SHOT_WIDTH=1920
# GAMECORE_SHOT_HEIGHT=1080) with GAMECORE_SHOT_MOCK, GAMECORE_SHOT_HARDWARE_JSON (the machine's
# `gamecore hardware --json`), GAMECORE_SHOT_CONFIG=scripts/screenshots/overview.toml,
# GAMECORE_SHOT_STATUS=scripts/screenshots/overview.json, GAMECORE_SHOT_COVERS (the pictures
# put together from the artwork docs/images/README.md names) and
# GAMECORE_SHOT_EDIT=game:pyrogenesis#priorities; the overview from a second one, with the wide
# banner as Veloren's picture. Some load on the CPUs meanwhile fills their bars. Overview cut to
# 980 pixels, hardware to 1010; then `oxipng -o 4 --strip safe`.
#
# GAMECORE_SHOT_COVERS=DIR gives the window the pictures in DIR for the games, each named after
# the key of the game's profile (veloren-voxygen.jpg); without it the cards show initials. Only
# pictures whose licence allows it may get into docs/images: add them to docs/images/README.md.
# GAMECORE_SHOT_EDIT=PROFILE is the profile the picture of the editor shows (default:
# game:wow.exe#priorities, of the example configuration).
#
# GAMECORE_SHOT_CONFIG=FILE puts another configuration than config.example.toml in place, and
# GAMECORE_SHOT_STATUS=FILE has the stand-in report that status (GAMECORE_MOCK_STATUS) instead
# of a game of its own; scripts/screenshots/overview.toml and overview.json make the overview
# in docs/images/overview.png.
#
# GAMECORE_SHOT_HARDWARE_JSON=FILE has the stand-in report that hardware (GAMECORE_MOCK_HARDWARE),
# made outside the sandbox with `gamecore hardware --json`: inside it systemd is not process 1,
# and the CPU weight and the units would show as not available.
#
# GAMECORE_SHOT_MOCK=PATH takes the window's stand-in daemon (ui/examples/mock-daemon.rs, built
# with `cargo build --example mock-daemon` in ui/) instead of a dry run: it shows Factorio of the
# example configuration as running and three games seen once, and the script adds pictures of
# the profile editor, of the assistant for a new game profile and of the detected games. The
# stand-in asks `gamecore` (GAMECORE) for the status and the hardware, which here is the daemon
# in a dry run beside it; the real daemon is out of reach in the sandbox, so nothing of the
# machine's own games or profiles shows.
#
# GAMECORE and GAMECORE_UI name the programs (default: gamecore and gamecore-ui from PATH).
# Needs bwrap, sway, grim, gdbus and dbus-daemon, and the directories /etc/gamecore, /var/lib/gamecore and
# /run/gamecore to exist (they do where GameCore is installed). With Nix:
#
#   GAMECORE=$(nix build .#gamecore --no-link --print-out-paths)/bin/gamecore \
#   GAMECORE_UI=$(nix build .#gamecore-ui --no-link --print-out-paths)/bin/gamecore-ui \
#   nix shell nixpkgs#bubblewrap nixpkgs#sway nixpkgs#grim nixpkgs#dbus -c scripts/screenshots.sh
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
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    mkdir -p "$work/etc" "$work/state" "$work/run" "$work/home"
    mkdir -m 700 "$work/xdg"
    cp "${GAMECORE_SHOT_CONFIG:-$repository/config.example.toml}" "$work/etc/config.toml"
    [ -z "${GAMECORE_SHOT_STATUS:-}" ] || cp "$GAMECORE_SHOT_STATUS" "$work/status.json"
    [ -z "${GAMECORE_SHOT_HARDWARE_JSON:-}" ] || cp "$GAMECORE_SHOT_HARDWARE_JSON" "$work/hardware.json"

    if [ -n "${GAMECORE_SHOT_COVERS:-}" ]; then
        mkdir -p "$work/home/.local/share/gamecore/covers"
        cp "$GAMECORE_SHOT_COVERS"/* "$work/home/.local/share/gamecore/covers/"
    fi

    bwrap --dev-bind / / \
        --bind "$work/etc" /etc/gamecore \
        --bind "$work/state" /var/lib/gamecore \
        --bind "$work/run" /run/gamecore \
        --unshare-pid --proc /proc --die-with-parent \
        -- "$0" --inside "$out" "$daemon" "$ui" "$work" "${GAMECORE_SHOT_MOCK:-}"
    exit
fi

# --- inside the sandbox ---------------------------------------------------------------------
out=$2
daemon=$3
ui=$4
work=$5
mock=${6:-}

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
window_socket=$socket
if [ -n "$mock" ]; then
    window_socket=/run/gamecore/mock.sock
    if [ -f "$work/hardware.json" ]; then
        export GAMECORE_MOCK_HARDWARE=$work/hardware.json
    fi
    if [ -f "$work/status.json" ]; then
        export GAMECORE_MOCK_STATUS=$work/status.json
    else
        export GAMECORE_MOCK_GAME='427520=Factorio'
    fi
    PATH=$(dirname "$daemon"):$PATH GAMECORE_MOCK_SEEN=1 \
        "$mock" "$window_socket" /etc/gamecore/config.toml >"$work/mock.log" 2>&1 &
    wait_for "$window_socket" "$work/mock.log"
fi

# No process with the name of a game is started here, not even in the sandbox: its own process
# namespace hides the host's processes from the sandbox, not the sandbox's from the host, and a
# GameCore service running on the host would take such a process for the game and switch its
# settings. A running game in the pictures comes from the stand-in daemon's status
# (GAMECORE_SHOT_STATUS), which no real process stands behind.

# A runtime directory and a session bus of their own, so that the headless compositor is not
# mistaken for the desktop's and a GameCore window open on the desktop (the program runs once
# per session bus) does not take over the start. The pages are switched over this bus; it ends
# with the sandbox.
export XDG_RUNTIME_DIR=$work/xdg
DBUS_SESSION_BUS_ADDRESS=$(dbus-daemon --session --fork --nopidfile --print-address=1)
export DBUS_SESSION_BUS_ADDRESS
unset WAYLAND_DISPLAY DISPLAY SWAYSOCK
# a home of its own: no theme, pictures or settings of the user, nothing written there
export HOME=$work/home
export XDG_CONFIG_HOME=$HOME/.config XDG_CACHE_HOME=$HOME/.cache \
    XDG_DATA_HOME=$HOME/.local/share XDG_STATE_HOME=$HOME/.local/state
width=${GAMECORE_SHOT_WIDTH:-1600}
height=${GAMECORE_SHOT_HEIGHT:-1000}

cat >"$work/sway.conf" <<CONFIG
xwayland disable
output HEADLESS-1 mode ${width}x${height}
default_border none
CONFIG
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    sway --config "$work/sway.conf" >"$work/sway.log" 2>&1 &
wait_for "$XDG_RUNTIME_DIR/wayland-1" "$work/sway.log"
export WAYLAND_DISPLAY=wayland-1

"$ui" --socket "$window_socket" >"$work/ui.log" 2>&1 &
sleep 4 # the first answers of the daemon are in

# act ACTION [PARAMETER]: what a click does, through the window's actions
act() {
    local parameter="[]"
    [ $# -lt 2 ] || parameter="[<'$2'>]"
    gdbus call --session --dest "$bus_name" \
        --object-path /io/github/dmopp/GameCore/window/1 \
        --method org.gtk.Actions.Activate "$1" "$parameter" "{}" >/dev/null
    sleep 1.5
}
# shot NAME HEIGHT: keep the upper HEIGHT pixels of the screen
shot() {
    grim -g "0,0 ${width}x$2" "$out/$1.png"
    echo "$out/$1.png"
}
act page overview && shot overview "${GAMECORE_SHOT_OVERVIEW:-$height}"
act page profiles && shot profiles "${GAMECORE_SHOT_PROFILES:-$height}"
act page hardware && shot hardware "${GAMECORE_SHOT_HARDWARE:-$height}"
if [ -n "$mock" ]; then
    act page profiles && act profiles-view list && shot detected "$height"
    act profiles-view cards && act edit "${GAMECORE_SHOT_EDIT:-game:wow.exe#priorities}" && shot editor "$height"
    act add-game '1942280=Brotato' && act editor-next && shot assistant "$height"
fi
# leaving ends the sandbox, and with it the daemon, the compositor and the window
