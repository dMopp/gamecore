#!/bin/sh
# Prints the licence texts of the crates that are linked into one of the two programs, for
# the file the packages install next to LICENSE. MIT and Apache-2.0 both ask for their text
# to accompany a copy; the programs link their crates statically, so the texts come along.
#
#   third-party-licenses.sh MANIFEST SOURCES...
#
# MANIFEST is Cargo.toml or ui/Cargo.toml. SOURCES are the directories that hold the unpacked
# crates as NAME-VERSION: "$CARGO_HOME"/registry/src/* after a build, or the vendor directory
# of the RPM. Run after the build, without network. The texts come from the very crates that
# were compiled, so the file cannot drift from Cargo.lock. Identical texts are printed once,
# with every crate they belong to.
set -eu

manifest=${1:?usage: third-party-licenses.sh MANIFEST SOURCES...}
shift
[ $# -gt 0 ] || {
    echo "third-party-licenses: no directory with crate sources given" >&2
    exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# What ends up in the program: no build scripts, no test-only crates, no procedural macros
# (they run while compiling), and only this platform's crates. The first line is the program.
cargo tree --manifest-path "$manifest" --locked --offline \
    --edges no-build,no-dev,no-proc-macro --target "$(rustc --print host-tuple)" \
    --prefix none --format '{p}' |
    sed 1d | awk '{ print $1 "-" substr($2, 2) }' | sort -u > "$work/crates"
[ -s "$work/crates" ] || {
    echo "third-party-licenses: cargo tree lists no crates for $manifest" >&2
    exit 1
}

: > "$work/order"
: > "$work/without"
while read -r crate; do
    dir=
    for sources in "$@"; do
        if [ -d "$sources/$crate" ]; then
            dir=$sources/$crate
            break
        fi
    done
    [ -n "$dir" ] || {
        echo "third-party-licenses: sources of $crate not found in: $*" >&2
        exit 1
    }
    licence=$(sed -n 's/^license *= *"\(.*\)"$/\1/p' "$dir/Cargo.toml" | head -n 1)
    found=0
    for file in "$dir"/LICEN[SC]E* "$dir"/COPYING* "$dir"/UNLICENSE* "$dir"/NOTICE*; do
        [ -f "$file" ] || continue
        found=1
        sum=$(cksum < "$file" | tr ' ' '-')
        if [ ! -f "$work/text-$sum" ]; then
            cp "$file" "$work/text-$sum"
            echo "$sum" >> "$work/order"
        fi
        echo "$crate ($licence): $(basename "$file")" >> "$work/users-$sum"
    done
    [ "$found" = 1 ] || echo "$crate ($licence)" >> "$work/without"
done < "$work/crates"

program=$(sed -n 's/^name *= *"\(.*\)"$/\1/p' "$manifest" | head -n 1)
echo "Licences of the Rust crates that are linked into $program"
echo
echo "$program itself is under the MIT licence, see LICENSE. It contains the crates below,"
echo "each under the licence its authors chose; where a crate offers a choice (\"MIT OR"
echo "Apache-2.0\"), $program uses it under either. Their texts follow."
echo
echo "Crates:"
while read -r crate; do
    for sources in "$@"; do
        if [ -d "$sources/$crate" ]; then
            licence=$(sed -n 's/^license *= *"\(.*\)"$/\1/p' "$sources/$crate/Cargo.toml" | head -n 1)
            echo "  $crate  ($licence)"
            break
        fi
    done
done < "$work/crates"
if [ -s "$work/without" ]; then
    echo
    echo "Crates that carry no licence file of their own (the licence is the one named):"
    sed 's/^/  /' "$work/without"
fi
while read -r sum; do
    echo
    echo "========================================================================"
    sed 's/^/  /' "$work/users-$sum"
    echo "========================================================================"
    echo
    cat "$work/text-$sum"
done < "$work/order"
