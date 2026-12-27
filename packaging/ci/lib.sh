# shellcheck shell=sh
# Shared by the build-* and verify-* scripts; sourced, not run.

# gamecore-0.1.0-alpha.1.tar.gz -> 0.1.0-alpha.1
version_of() {
    name=$(basename "$1")
    case $name in
        gamecore-*.tar.gz) ;;
        *)
            echo "expected gamecore-VERSION.tar.gz, got $name" >&2
            exit 1
            ;;
    esac
    name=${name#gamecore-}
    printf '%s\n' "${name%.tar.gz}"
}

# Runs a command as an unprivileged user in a directory that is handed over to that user.
# Packages are not built as root (makepkg refuses to), and two tests of the daemon expect an
# unprivileged user: as root they do not see the processes they made up.
#   as_builder DIR COMMAND...
as_builder() {
    dir=$1
    shift
    id builder > /dev/null 2>&1 || useradd -m builder
    chown -R builder "$dir"
    (cd "$dir" && runuser -u builder -- env HOME=/home/builder "$@")
}

# After the packages are installed: the programs run, the configuration is accepted, the
# unit is one systemd takes. $1: the version the programs must report.
verify_installed() {
    echo "== gamecore --version"
    gamecore --version
    gamecore --version | grep -qF "$1"
    echo "== gamecore check /etc/gamecore/config.toml"
    gamecore check /etc/gamecore/config.toml | tee /tmp/gamecore-check
    echo "== the Wine template is active: unchanged, and tried in this order"
    gamecore template wine > /tmp/gamecore-template
    sed -n '/^# GameCore template "wine"/,$p' /etc/gamecore/config.toml > /tmp/gamecore-installed
    # sha256sum is in coreutils; cmp and diff are not in every base image (archlinux)
    test "$(sha256sum < /tmp/gamecore-template)" = "$(sha256sum < /tmp/gamecore-installed)"
    echo "identical to gamecore template wine ($(wc -l < /tmp/gamecore-template) lines)"
    order=$(sed -n '/^regex profiles/,$p' /tmp/gamecore-check | awk '$1 == "priority" { printf "%s:%s ", $2, $3 }')
    echo "$order"
    test "$order" = "100:wine-steam 100:wine-system 100:wine-launchers 100:wine-launcher-dirs 0:wine-games "
    rm -f /tmp/gamecore-check /tmp/gamecore-template /tmp/gamecore-installed
    echo "== gamecore hardware"
    gamecore hardware
    echo "== systemd-analyze verify"
    systemd-analyze verify /usr/lib/systemd/system/gamecore.service
    grep -qx 'ExecStart=/usr/bin/gamecore run' /usr/lib/systemd/system/gamecore.service
    echo "== gamecore-ui --version, --help"
    gamecore-ui --version
    gamecore-ui --version | grep -qF "$1"
    gamecore-ui --help > /dev/null
    echo "== files of the window"
    test -f /usr/share/applications/io.github.dmopp.GameCore.desktop
    # what software centres show (AppStream); its newest release is this version
    grep -qF "<release version=\"$1\"" /usr/share/metainfo/io.github.dmopp.GameCore.metainfo.xml
    test -f /usr/share/icons/hicolor/scalable/apps/io.github.dmopp.GameCore.svg
    test -f /usr/share/icons/hicolor/symbolic/apps/io.github.dmopp.GameCore-symbolic.svg
    echo "== active lines in /etc/gamecore/config.toml before the template (none, or what the package sets)"
    sed '/^# GameCore template "wine"/,$d' /etc/gamecore/config.toml | grep -v '^#' | grep . || true
}

# After the packages are removed: nothing of them is left on this file system. Other file
# systems (the directory with the packages, /proc, /sys) are not looked at, nor is $1, the
# unpacked source tree these scripts are run from.
verify_removed() {
    echo "== left behind after removal"
    left=$(find / -xdev -path "$1" -prune -o \( -iname '*gamecore*' \) -print 2> /dev/null || true)
    if [ -n "$left" ]; then
        printf '%s\n' "$left"
        exit 1
    fi
    echo "nothing"
}

# The documentation lies as in the source tree: the README and what it links to beside it,
# the pages of docs/ with their images, but not docs/releases.
# $1: the directory it was installed to. $2: the name the changelog has there (default
# CHANGELOG.md; Debian's dh_installchangelogs installs it as changelog.gz, as its policy says).
verify_docs() {
    echo "== documentation in $1"
    for file in README.md "${2:-CHANGELOG.md}" SECURITY.md config.example.toml docs/README.md \
        docs/configuration.md docs/protocol.md docs/images/overview.png \
        docs/images/README.md; do
        if [ ! -s "$1/$file" ]; then
            echo "missing: $1/$file" >&2
            return 1
        fi
    done
    if [ -e "$1/docs/releases" ]; then
        echo "must not be installed: $1/docs/releases" >&2
        return 1
    fi
    echo "README.md and $(find "$1/docs" -name '*.md' | wc -l) pages in docs/"
}
