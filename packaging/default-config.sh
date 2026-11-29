#!/bin/sh
# Prints the configuration file the distribution packages install as
# /etc/gamecore/config.toml: config.example.toml with every active line commented out, and
# after it a template of ready-made profiles, active.
#
#   default-config.sh [-t TEMPLATE] EXAMPLE ['KEY = VALUE' ...]
#
# The example shows every key, and its sample profiles (a Blizzard pattern, Factorio, a start
# command for wow.exe) would be live if the file were installed as it is. Commented out, it
# still documents every key in place and changes nothing.
#
# TEMPLATE is a file of profiles that are to apply as installed: src/templates/wine.toml, what
# `gamecore template wine` prints. It is appended unchanged, so the installed profiles are
# the template of this very version and cannot drift from it.
#
# Each further argument is one top-level assignment the package wants to be active, e.g.
# 'write_group = "sudo"' on Debian: it replaces the commented line of that key. A key the
# example does not have is an error, so a renamed key fails the build instead of being lost.
#
# All of it is generated when the package is built; the build runs `gamecore check` on it.
set -eu

usage='usage: default-config.sh [-t TEMPLATE] EXAMPLE ['\''KEY = VALUE'\'' ...]'
template=
if [ "${1:-}" = -t ]; then
    template=${2:?$usage}
    shift 2
    [ -f "$template" ] || {
        echo "default-config: no such template: $template" >&2
        exit 1
    }
fi
example=${1:?$usage}
shift

text=$(sed -e 's/^\([^#[:space:]]\)/#\1/' "$example")

for assignment in "$@"; do
    key=${assignment%%=*}
    key=${key%% *}
    case $key in
        '' | *[!a-z0-9_]*)
            echo "default-config: not a top-level assignment: $assignment" >&2
            exit 1
            ;;
    esac
    # only the top-level keys, which come before the first table
    line=$(printf '%s\n' "$text" | sed -n "/^#\\[/q;/^#${key}[[:space:]]*=/=" | head -n 1)
    if [ -z "$line" ]; then
        echo "default-config: $example has no top-level key '$key'" >&2
        exit 1
    fi
    text=$(printf '%s\n' "$text" | awk -v n="$line" -v new="$assignment" \
        'NR == n { print new "    # set by the package"; next } { print }')
done

if [ -n "$template" ]; then
    cat <<'EOF'
# As installed by the package, the settings in the first part of this file are commented
# out: GameCore runs with its defaults (every game Steam starts counts and gets the general
# profile). Remove the leading '#' of a line to change it. Lines that were comments in the
# first place start with '# ', a setting with '#' alone.
#
# The second part, at the end of this file, is active: the Wine template, which makes Wine
# and Proton games that Steam does not start count as games as well.
#
# After a change:  gamecore check && systemctl reload gamecore
#
EOF
else
    cat <<'EOF'
# As installed by the package, every setting below is commented out: GameCore runs with its
# defaults (every game Steam starts counts and gets the general profile). Remove the leading
# '#' of a line to change it, then:  gamecore check && systemctl reload gamecore
# Lines that were comments in the first place start with '# ', a setting with '#' alone.
#
EOF
fi
printf '%s\n' "$text"

if [ -n "$template" ]; then
    cat <<'EOF'

# ==========================================================================================
# Active as installed: everything from here to the end of the file. It is what
# `gamecore template wine` prints, unchanged. With it, a Windows program that Wine or Proton
# runs outside Steam (Battle.net, Lutris, Heroic, Bottles ...) is a game and gets the general
# profile; known launchers and the programs Wine runs itself are left out.
# `gamecore check` lists these profiles in the order they are tried.
# To do without it, delete this part or comment it out.
# ==========================================================================================

EOF
    cat "$template"
fi
