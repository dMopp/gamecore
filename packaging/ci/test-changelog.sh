#!/bin/sh
# Tests changelog.sh on small made-up changelogs: what has to pass, what has to fail, and the
# release text it puts together. Run from anywhere; it works in a temporary directory.
set -eu

script=$(cd "$(dirname "$0")" && pwd)/changelog.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

# tree NAME VERSION: a directory with a Cargo.toml of that version; the changelog comes on stdin
tree() {
    mkdir -p "$work/$1"
    printf '[package]\nname = "x"\nversion = "%s"\n' "$2" >"$work/$1/Cargo.toml"
    cat >"$work/$1/CHANGELOG.md"
}
# expect pass|fail NAME DESCRIPTION
expect() {
    if (cd "$work/$2" && sh "$script" check) >"$work/$2.out" 2>&1; then result=pass; else result=fail; fi
    if [ "$result" = "$1" ]; then
        echo "ok      $3"
    else
        echo "FAILED  $3: expected $1, got $result"
        sed 's/^/        /' "$work/$2.out"
        failed=1
    fi
}

R=https://github.com/o/r

tree released 1.1.0 <<EOF
# Changelog

## [Unreleased]

## [1.1.0] - 2026-12-02

### Added

- More, see [the page](docs/page.md#part) and [the site]($R).

## [1.0.0] - 2026-12-01

### Added

- Everything.

[Unreleased]: $R/compare/v1.1.0...HEAD
[1.1.0]: $R/compare/v1.0.0...v1.1.0
[1.0.0]: $R/releases/tag/v1.0.0
EOF
expect pass released "a released version with its section and correct links"

tree unreleased 1.2.0 <"$work/released/CHANGELOG.md"
expect pass unreleased "a version not released yet, with [Unreleased]"

sed '/^## \[Unreleased\]/d; /^\[Unreleased\]/d' "$work/released/CHANGELOG.md" | tree no-unreleased 1.2.0
expect fail no-unreleased "a version without section and without [Unreleased]"

sed 's/^## \[1.0.0\] - 2026-12-01/## [1.0.0] 2026-12-01/' "$work/released/CHANGELOG.md" | tree bad-heading 1.1.0
expect fail bad-heading "a heading without the dash before the date"

sed 's/^## \[1.0.0\] - 2026-12-01/## [1.0.0] - 2026-12-09/' "$work/released/CHANGELOG.md" | tree order 1.1.0
expect fail order "an older version dated after the newer one"

sed 's#^\[1.1.0\]: .*#[1.1.0]: '"$R"'/releases/tag/v1.0.0#' "$work/released/CHANGELOG.md" | tree wrong-link 1.1.0
expect fail wrong-link "a link reference that points to another version"

sed '/^\[1.0.0\]: /d' "$work/released/CHANGELOG.md" | tree missing-link 1.1.0
expect fail missing-link "a heading without its link reference"

sed 's#^\[Unreleased\]: .*#[Unreleased]: '"$R"'/compare/v1.0.0...HEAD#' "$work/released/CHANGELOG.md" | tree stale-unreleased 1.1.0
expect fail stale-unreleased "[Unreleased] still comparing from an older version"

printf '[0.9.0]: %s/releases/tag/v0.9.0\n' "$R" | cat "$work/released/CHANGELOG.md" - | tree orphan-link 1.1.0
expect fail orphan-link "a link reference without a section"

sed '/^\[/d' "$work/released/CHANGELOG.md" | tree no-links 1.1.0
expect pass no-links "no link references at all"

# the release text
mkdir -p "$work/released/docs/releases"
printf '# Release 1.1.0\n\nRead this first.\n' >"$work/released/docs/releases/v1.1.0.md"
(cd "$work/released" && sh "$script" notes 1.1.0 "$R") >"$work/notes.md"
cat >"$work/expected.md" <<EOF
# Release 1.1.0

Read this first.

## Changelog

### Added

- More, see [the page]($R/blob/v1.1.0/docs/page.md#part) and [the site]($R).
EOF
if diff -u "$work/expected.md" "$work/notes.md" >"$work/notes.diff"; then
    echo "ok      release text: notes file, then the section; tree links absolute, others as they were"
else
    echo "FAILED  release text"
    sed 's/^/        /' "$work/notes.diff"
    failed=1
fi
if (cd "$work/released" && sh "$script" notes 1.0.0 "$R") | grep -q '^## Changelog'; then
    echo "FAILED  release text without notes file has a Changelog heading"
    failed=1
else
    echo "ok      release text without a notes file is the section alone"
fi
if (cd "$work/unreleased" && sh "$script" notes 1.2.0 "$R") >/dev/null 2>"$work/missing.err"; then
    echo "FAILED  release text of a version without section did not fail"
    failed=1
elif grep -q 'no section "## \[1.2.0\] - YYYY-MM-DD"' "$work/missing.err"; then
    echo "ok      release text of a version without section fails and says why"
else
    echo "FAILED  release text of a version without section: unclear message: $(cat "$work/missing.err")"
    failed=1
fi

echo
if [ "$failed" -ne 0 ]; then
    echo "test-changelog: FAILED"
    exit 1
fi
echo "test-changelog: all passed"
