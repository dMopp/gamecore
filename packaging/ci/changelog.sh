#!/bin/sh
# CHANGELOG.md, read the way Keep a Changelog writes it. Run from the top of the source tree.
#
#   changelog.sh check
#       The headings are "## [Unreleased]" or "## [VERSION] - YYYY-MM-DD", no version twice,
#       Unreleased first. The version in Cargo.toml has a section of its own, or is not
#       released yet and its changes stand under Unreleased. If there are link references
#       at the bottom, every heading has one and each points where it should: Unreleased to
#       the comparison of the newest version with HEAD, a version to its release or to the
#       comparison with the version before it.
#
#   changelog.sh notes VERSION [REPOSITORY_URL]
#       The text of the GitHub release of VERSION: docs/releases/vVERSION.md if there is one,
#       then the CHANGELOG section of VERSION without its heading. Links to files of the
#       tree are made absolute (REPOSITORY_URL/blob/vVERSION/…), because a release text has
#       no place in the tree. Fails, saying so, if the section is missing.
#       REPOSITORY_URL defaults to https://github.com/dMopp/gamecore.
set -eu

changelog=CHANGELOG.md
[ -f "$changelog" ] || {
    echo "changelog.sh: no $changelog here; run from the top of the source tree" >&2
    exit 1
}

# The lines of the section of version $1, without its heading, without the blank lines at its
# ends. Nothing if there is no such section.
section() {
    awk -v version="$1" '
        BEGIN { want = "## [" version "] - " }
        index($0, want) == 1 && $0 ~ /^## \[[^]]+\] - [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]$/ {
            inside = 1; next
        }
        inside && (/^## / || /^\[[^]]+\]: /) { exit }
        inside { lines[++n] = $0 }
        END {
            first = 1; while (first <= n && lines[first] ~ /^[[:space:]]*$/) first++
            last = n;  while (last >= first && lines[last] ~ /^[[:space:]]*$/) last--
            for (i = first; i <= last; i++) print lines[i]
        }' "$changelog"
}

case ${1:-} in
check)
    version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
    awk -v version="$version" '
        function fail(message) { print "CHANGELOG.md:" NR ": " message > "/dev/stderr"; failed = 1 }
        /^## / {
            if ($0 == "## [Unreleased]") {
                if (count > 0) fail("[Unreleased] has to come before every version")
                if (unreleased) fail("[Unreleased] twice")
                unreleased = 1; order[++count] = "Unreleased"; next
            }
            if ($0 !~ /^## \[[^]]+\] - [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]$/) {
                fail("a heading is \"## [Unreleased]\" or \"## [VERSION] - YYYY-MM-DD\", not: " $0)
                next
            }
            name = substr($0, 5); sub(/\].*/, "", name)
            date = $0; sub(/.* - /, "", date)
            if (name in seen) fail("version " name " twice")
            if (previous_date != "" && date > previous_date)
                fail(name " (" date ") is newer than the version above it (" previous_date ")")
            seen[name] = 1; order[++count] = name; previous_date = date
            next
        }
        /^\[[^]]+\]: / {
            name = substr($0, 2); sub(/\].*/, "", name)
            url = $0; sub(/^\[[^]]+\]: */, "", url)
            if (name in link) fail("link reference [" name "] twice")
            link[name] = url; links++
        }
        END {
            if (count == 0) { print "CHANGELOG.md: no section at all" > "/dev/stderr"; exit 1 }
            if (!(version in seen) && !unreleased) {
                print "CHANGELOG.md: version " version " of Cargo.toml has no section, and there is no [Unreleased] to collect its changes" > "/dev/stderr"
                failed = 1
            }
            if (links) {
                newest = ""
                for (i = 1; i <= count; i++) {
                    name = order[i]
                    if (!(name in link)) { print "CHANGELOG.md: [" name "] has no link reference at the bottom" > "/dev/stderr"; failed = 1; continue }
                    url = link[name]
                    base = url; sub(/\/(compare|releases)\/.*/, "", base)
                    if (name == "Unreleased") continue
                    if (newest == "") newest = name
                    older = ""
                    for (j = i + 1; j <= count; j++) if (order[j] != "Unreleased") { older = order[j]; break }
                    ok = (url == base "/releases/tag/v" name)
                    if (older != "") ok = ok || (url == base "/compare/v" older "...v" name)
                    if (!ok) {
                        print "CHANGELOG.md: [" name "] points to " url "; expected " base "/releases/tag/v" name (older != "" ? " or " base "/compare/v" older "...v" name : "") > "/dev/stderr"
                        failed = 1
                    }
                }
                if ("Unreleased" in link) {
                    url = link["Unreleased"]; base = url; sub(/\/compare\/.*/, "", base)
                    if (newest != "" && url != base "/compare/v" newest "...HEAD") {
                        print "CHANGELOG.md: [Unreleased] points to " url "; expected " base "/compare/v" newest "...HEAD" > "/dev/stderr"
                        failed = 1
                    }
                }
                for (name in link) if (!(name in seen) && name != "Unreleased") {
                    print "CHANGELOG.md: link reference [" name "] has no section" > "/dev/stderr"; failed = 1
                }
            }
            if (failed) exit 1
            if (version in seen) print "CHANGELOG.md: version " version " has its section"
            else print "CHANGELOG.md: version " version " is not released yet; its changes go under [Unreleased]"
        }' "$changelog"
    ;;
notes)
    version=${2:?usage: changelog.sh notes VERSION [REPOSITORY_URL]}
    repository=${3:-https://github.com/dMopp/gamecore}
    text=$(section "$version")
    if [ -z "$text" ]; then
        echo "changelog.sh: CHANGELOG.md has no section \"## [$version] - YYYY-MM-DD\" with something in it." >&2
        echo "Move what stands under [Unreleased] into such a section, with the date of the release, before tagging v$version." >&2
        exit 1
    fi
    notes=docs/releases/v$version.md
    if [ -f "$notes" ]; then
        cat "$notes"
        printf '\n## Changelog\n\n'
    fi
    # links to files of the tree point into the tagged tree; anchors and full URLs stay
    printf '%s\n' "$text" |
        sed -E "s#\]\(([^)#:][^):]*)\)#](${repository}/blob/v${version}/\1)#g"
    ;;
*)
    sed -n '2,/^set -/{/^set -/d;s/^# \{0,1\}//;p}' "$0"
    exit 2
    ;;
esac
