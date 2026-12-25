#!/bin/sh
# The version is written down in six places, and the two short descriptions (the service and
# the window) and the homepage in each package format; they must agree. Run from the top of the tree.
set -eu

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
ui=$(sed -n 's/^version = "\(.*\)"$/\1/p' ui/Cargo.toml | head -n 1)
arch=$(sed -n 's/^_pkgver=//p' packaging/arch/PKGBUILD)
rpm=$(sed -n 's/^%global upstream_version //p' packaging/rpm/gamecore.spec)
rpm_tag=$(sed -n 's/^Version: *//p' packaging/rpm/gamecore.spec)
deb=$(sed -n '1s/^gamecore (\(.*\)-[^-]*).*/\1/p' packaging/deb/debian/changelog)
tilde=$(printf '%s' "$version" | sed 's/-/~/')

fail=0
check() {
    if [ "$2" != "$3" ]; then
        echo "$1 says $2, expected $3" >&2
        fail=1
    fi
}
check ui/Cargo.toml "$ui" "$version"
check packaging/arch/PKGBUILD "$arch" "$version"
check "packaging/rpm/gamecore.spec (upstream_version)" "$rpm" "$version"
check "packaging/rpm/gamecore.spec (Version)" "$rpm_tag" "$tilde"
check packaging/deb/debian/changelog "$deb" "$tilde"

# The commands to install: every address, and every package file they name, is of this version.
# In a file's name pacman's version has no hyphen, and GitHub makes the "~" of RPM and DEB a dot.
for doc in README.md docs/installation.md packaging/README.md; do
    for named in $(grep -oE '(releases/download|refs/tags)/v[0-9][0-9A-Za-z.-]*|gamecore(-ui)?[-_][0-9][^ /]*\.(pkg\.tar\.zst|rpm|deb)' "$doc" | sort -u); do
        file=${named#gamecore}
        file=${file#-ui}
        case $named in
            "releases/download/v$version" | "refs/tags/v$version" | "refs/tags/v$version.tar.gz") ;;
            *.pkg.tar.zst) case $file in "-$(printf '%s' "$version" | tr -d -)"-*) ;; *) check "$doc" "$named" "version $version" ;; esac ;;
            *.rpm | *.deb) case $file in [-_]"$tilde"-* | [-_]"$(printf '%s' "$tilde" | tr '~' .)"-*) ;; *) check "$doc" "$named" "version $version" ;; esac ;;
            *) check "$doc" "$named" "version $version" ;;
        esac
    done
done

# What software centres show (AppStream): its newest release is this version
metainfo=data/io.github.dmopp.GameCore.metainfo.xml
appstream=$(sed -n 's/^ *<release version="\([^"]*\)".*/\1/p' "$metainfo" | head -n 1)
check "$metainfo (newest release)" "$appstream" "$version"

# One short description everywhere: the <summary> of the AppStream file, for the daemon and
# for the stores, and one for the window. Debian's synopsis starts in lower case.
summary=$(sed -n 's|^ *<summary>\(.*\)</summary>$|\1|p' "$metainfo")
window=$(sed -n 's/^description = "\(.*\)"$/\1/p' ui/Cargo.toml)
lower() { printf '%s%s' "$(printf '%s' "$1" | cut -c1 | tr '[:upper:]' '[:lower:]')" "$(printf '%s' "$1" | cut -c2-)"; }
check "Cargo.toml (description)" "$(sed -n 's/^description = "\(.*\)"$/\1/p' Cargo.toml)" "$summary"
check "nix/package.nix (description)" "$(sed -n 's/^ *description = "\(.*\)";$/\1/p' nix/package.nix)" "$summary"
check "nix/ui-package.nix (description)" "$(sed -n 's/^ *description = "\(.*\)";$/\1/p' nix/ui-package.nix)" "$window"
check "packaging/rpm/gamecore.spec (Summary)" "$(sed -n '1,/^%description/s/^Summary: *//p' packaging/rpm/gamecore.spec)" "$summary"
check "packaging/rpm/gamecore.spec (Summary of ui)" "$(sed -n '/^%package *ui/,/^%description/s/^Summary: *//p' packaging/rpm/gamecore.spec)" "$window"
check "packaging/deb/debian/control (gamecore)" "$(sed -n 's/^Description: //p' packaging/deb/debian/control | sed -n 1p)" "$(lower "$summary")"
check "packaging/deb/debian/control (gamecore-ui)" "$(sed -n 's/^Description: //p' packaging/deb/debian/control | sed -n 2p)" "$(lower "$window")"
for pkgbuild in packaging/arch/PKGBUILD packaging/aur/PKGBUILD; do
    check "$pkgbuild (pkgdesc)" "$(sed -n "s/^pkgdesc='\(.*\)'$/\1/p" "$pkgbuild")" "$summary"
    check "$pkgbuild (pkgdesc of gamecore-ui)" "$(sed -n "s/^  pkgdesc='\(.*\)'$/\1/p" "$pkgbuild")" "$window"
done

# One homepage everywhere: the <url type="homepage"> of the AppStream file (the website). The
# repository stays the place of the source code (Cargo's repository, Debian's Vcs-*, and the
# tarball the Arch and RPM packages download).
homepage=$(sed -n 's|^ *<url type="homepage">\(.*\)</url>$|\1|p' "$metainfo")
check "Cargo.toml (homepage)" "$(sed -n 's/^homepage = "\(.*\)"$/\1/p' Cargo.toml)" "$homepage"
check "ui/Cargo.toml (homepage)" "$(sed -n 's/^homepage = "\(.*\)"$/\1/p' ui/Cargo.toml)" "$homepage"
check "nix/package.nix (homepage)" "$(sed -n 's/^ *homepage = "\(.*\)";$/\1/p' nix/package.nix)" "$homepage"
check "nix/ui-package.nix (homepage)" "$(sed -n 's/^ *homepage = "\(.*\)";$/\1/p' nix/ui-package.nix)" "$homepage"
check "packaging/rpm/gamecore.spec (URL)" "$(sed -n 's/^URL: *//p' packaging/rpm/gamecore.spec)" "$homepage"
check "packaging/deb/debian/control (Homepage)" "$(sed -n 's/^Homepage: //p' packaging/deb/debian/control)" "$homepage"
for pkgbuild in packaging/arch/PKGBUILD packaging/aur/PKGBUILD; do
    check "$pkgbuild (url)" "$(sed -n "s/^url='\(.*\)'$/\1/p" "$pkgbuild")" "$homepage"
done
check "packaging/aur/.SRCINFO (url)" "$(sed -n 's/^\turl = //p' packaging/aur/.SRCINFO)" "$homepage"
[ "$fail" = 0 ] && echo "all name version $version, the same short description and the homepage $homepage"
exit "$fail"
