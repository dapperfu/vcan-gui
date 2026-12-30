#!/bin/sh
# Purpose: Print the filename of a Debian package or a Windows archive from Git provenance.
# Constraints: Usage: deb-name.sh [name] [extension]. The extension is deb unless given.
# Rationale: The filename must name the exact commit, and must not borrow an ancestor tag.
# Constraints: Fails when Git metadata is missing, or when several tags point at HEAD and none was chosen.
# Reference: plans/20261229_182104_linux-socketcan-gui.md
# Reference: plans/20261229_220700_github-actions-releases.md
# Reference: .claude/rules/packaging.md
set -eu

stem=${1:-vcan-rs}
extension=${2:-deb}

if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "deb-name: Git metadata is missing" >&2
    exit 1
fi

commit=$(git rev-parse HEAD 2>/dev/null) || {
    echo "deb-name: Git metadata is missing" >&2
    exit 1
}
commit=$(printf '%s' "$commit" | cut -c1-12 | tr 'A-F' 'a-f')
case $commit in
    [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
    *)
        echo "deb-name: Git metadata is missing" >&2
        exit 1
        ;;
esac

date=$(TZ=UTC git log -1 --format='%cd' --date=format-local:'%Y%m%d' 2>/dev/null) || {
    echo "deb-name: Git metadata is missing" >&2
    exit 1
}
case $date in
    [0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]) ;;
    *)
        echo "deb-name: Git metadata is missing" >&2
        exit 1
        ;;
esac

tags=$(git tag --points-at HEAD)
tag=
if [ -n "${DEB_TAG:-}" ]; then
    if ! printf '%s\n' "$tags" | grep -Fx -- "$DEB_TAG" >/dev/null; then
        echo "deb-name: DEB_TAG=$DEB_TAG is not a tag of this commit" >&2
        exit 1
    fi
    tag=$DEB_TAG
elif [ -n "$tags" ]; then
    count=$(printf '%s\n' "$tags" | grep -c .)
    if [ "$count" -gt 1 ]; then
        echo "deb-name: several tags point at this commit; set DEB_TAG" >&2
        exit 1
    fi
    tag=$tags
fi

dirty=
if [ -n "$(git status --porcelain --ignore-submodules=none)" ]; then
    dirty=.dirty
fi

if [ -n "$tag" ]; then
    printf '%s-%s~git%s.%s%s.%s\n' "$stem" "$tag" "$date" "$commit" "$dirty" "$extension"
else
    printf '%s~git%s.%s%s.%s\n' "$stem" "$date" "$commit" "$dirty" "$extension"
fi
