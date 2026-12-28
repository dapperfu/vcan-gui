#!/bin/sh
# Purpose: Build every program and pack them into one self-extracting Windows installer.
# Rationale: The C runtime is linked in. The toolchain's bin folder has its own, possibly older, vcruntime140.dll, which the programs would load.
# Assumptions: Run by `make win`. NSIS comes from MSYS2: pacman -S mingw-w64-ucrt-x86_64-nsis
# Constraints: Builds in its own target folder, because other compiler flags would make every `make build` start over.
# Reference: plans/20261227_210151_windows-installer.md
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$root"

for tool in cargo cygpath makensis; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "make win: $tool not found. It needs Windows with Rust, MSYS2 and NSIS (pacman -S mingw-w64-ucrt-x86_64-nsis)" >&2
        exit 1
    }
done
for folder in applications/*/; do
    program=$(basename "$folder").exe
    grep -qF "\"$program\"" packaging/win.nsi || {
        echo "make win: $program is missing in packaging/win.nsi" >&2
        exit 1
    }
done

# Git Bash running MSYS2's make loses TMP. The linker and makensis would then write to C:\WINDOWS.
TMP=${TMP:-$(cygpath -w /tmp)}
TEMP=$TMP
export TMP TEMP

export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static'
cargo build --release --locked --target-dir target/win

version=$(tr -d '\r' < Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -n 1)
tag=$(git describe --tags --abbrev=0 2>/dev/null || echo "v$version")
dirty=
[ -z "$(git status --porcelain)" ] || dirty=+dirty
mkdir -p build/win
out=build/win/vcan-rs-${tag}_$(date +%Y%m%d%H%M%S)${dirty}-setup.exe

makensis -V2 -WX \
    "-DVERSION=$version" \
    "-DBIN_DIR=$(cygpath -w "$root/target/win/release")" \
    "-DROOT=$(cygpath -w "$root")" \
    "-DOUT=$(cygpath -w "$root/$out")" \
    "$(cygpath -w "$root/packaging/win.nsi")"
echo "$out"
