#!/bin/sh
# Purpose: Check package filenames against the provenance rule.
# Reference: plans/20261229_182104_linux-socketcan-gui.md
# Reference: plans/20261229_220700_github-actions-releases.md
# Reference: .claude/rules/packaging.md
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
script=$root/packaging/deb-name.sh
fail=0

pass() { printf 'ok %s\n' "$1"; }
bad() { printf 'not ok %s\n' "$1"; fail=1; }

expect() {
    name=$1
    want=$2
    got=$3
    if [ "$got" = "$want" ]; then
        pass "$name"
    else
        bad "$name: got '$got' want '$want'"
    fi
}

repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
git config user.name 'deb-name-test'
git config user.email 'deb-name-test@example.local'
printf 'one\n' > file
git add file
GIT_AUTHOR_DATE='2026-12-08T15:00:00Z' GIT_COMMITTER_DATE='2026-12-08T15:00:00Z' git commit -q -m one
commit=$(git rev-parse HEAD | cut -c1-12)

got=$(DEB_TAG= "$script" powerpc-vle-llvm)
expect 'untagged clean' "powerpc-vle-llvm~git20261208.${commit}.deb" "$got"

got=$(DEB_TAG= "$script" powerpc-vle-llvm exe)
expect 'untagged clean exe' "powerpc-vle-llvm~git20261208.${commit}.exe" "$got"

printf 'dirty\n' >> file
got=$("$script" powerpc-vle-llvm)
expect 'untagged dirty' "powerpc-vle-llvm~git20261208.${commit}.dirty.deb" "$got"
git checkout -q -- file

git tag v1.0.0
got=$("$script" powerpc-vle-llvm)
expect 'tagged clean' "powerpc-vle-llvm-v1.0.0~git20261208.${commit}.deb" "$got"

printf 'dirty\n' >> file
got=$("$script" powerpc-vle-llvm)
expect 'tagged dirty' "powerpc-vle-llvm-v1.0.0~git20261208.${commit}.dirty.deb" "$got"

got=$("$script" powerpc-vle-llvm exe)
expect 'tagged dirty exe' "powerpc-vle-llvm-v1.0.0~git20261208.${commit}.dirty.exe" "$got"
git checkout -q -- file

printf 'two\n' > file
git add file
GIT_AUTHOR_DATE='2026-12-09T15:00:00Z' GIT_COMMITTER_DATE='2026-12-09T15:00:00Z' git commit -q -m two
if "$script" powerpc-vle-llvm >/tmp/deb-name-ancestor.out 2>/tmp/deb-name-ancestor.err; then
    ancestor=$(cat /tmp/deb-name-ancestor.out)
    case $ancestor in
        *v1.0.0*) bad "ancestor tag used: $ancestor" ;;
        powerpc-vle-llvm~git20261209.*) pass 'ancestor tag rejected' ;;
        *) bad "ancestor tag unexpected name: $ancestor" ;;
    esac
else
    bad 'ancestor tag: script failed on an untagged later commit'
fi

git tag v1.0.1
git tag v1.0.2
if "$script" powerpc-vle-llvm >/tmp/deb-name-multi.out 2>/tmp/deb-name-multi.err; then
    bad 'multiple tags: script succeeded'
else
    pass 'multiple tags rejected'
fi
got=$(DEB_TAG=v1.0.1 "$script" powerpc-vle-llvm)
commit2=$(git rev-parse HEAD | cut -c1-12)
expect 'selected tag' "powerpc-vle-llvm-v1.0.1~git20261209.${commit2}.deb" "$got"

empty=$(mktemp -d)
if (cd "$empty" && "$script" powerpc-vle-llvm >/tmp/deb-name-missing.out 2>/tmp/deb-name-missing.err); then
    bad 'missing Git metadata: script succeeded'
else
    pass 'missing Git metadata rejected'
fi
rm -rf "$empty"

if [ "$fail" -ne 0 ]; then
    exit 1
fi
echo 'all filename tests passed'
