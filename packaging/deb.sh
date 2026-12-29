#!/bin/sh
# Purpose: Build every program and pack them into one Debian package.
# Rationale: The filename carries Git provenance, and postinst grants vcand CAP_NET_ADMIN.
# Assumptions: Run by `make deb` on Linux with dpkg-deb.
# Constraints: Fails when Git metadata is missing or several tags point at HEAD.
# Reference: plans/20261229_182104_linux-socketcan-gui.md
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$root"

for tool in cargo dpkg-deb dpkg; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "make deb: $tool not found" >&2
        exit 1
    }
done

name=$(packaging/deb-name.sh vcan-rs)
version=$(tr -d '\r' < Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -n 1)
arch=$(dpkg --print-architecture)
commit=$(git rev-parse HEAD | cut -c1-12)
date=$(TZ=UTC git log -1 --format='%cd' --date=format-local:'%Y%m%d')

cargo build --release --locked

target_dir=${CARGO_TARGET_DIR:-target}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/usr/bin" "$stage/usr/share/applications" "$stage/usr/share/doc/vcan-rs" "$stage/DEBIAN"

for folder in applications/*/; do
    program=$(basename "$folder")
    cp "$target_dir/release/$program" "$stage/usr/bin/$program"
done
cp packaging/vcan-gui.desktop "$stage/usr/share/applications/vcan-gui.desktop"
cp README.md "$stage/usr/share/doc/vcan-rs/README.md"
cp packaging/deb-postinst.sh "$stage/DEBIAN/postinst"
chmod 755 "$stage/DEBIAN/postinst"

cat > "$stage/DEBIAN/control" <<EOF
Package: vcan-rs
Version: ${version}~git${date}.${commit}
Architecture: ${arch}
Maintainer: vcan-rs
Depends: libcap2-bin
Section: electronics
Priority: optional
Description: Shared CAN interfaces and Virtual CAN Manager
 The broker owns CAN adapters and kernel vcan devices and shares them
 between programs. Virtual CAN Manager binds, starts and stops interfaces.
EOF

mkdir -p build
out=build/$name
fakeroot dpkg-deb --build "$stage" "$out"
echo "$out"
