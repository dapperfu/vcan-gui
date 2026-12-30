#!/bin/sh
# Purpose: Build every program and pack them into one self-extracting Windows file.
# Rationale: The C runtime is linked in. The toolchain's bin folder has its own, possibly older, vcruntime140.dll, which the programs would load.
# Rationale: The archive uses the official 7-Zip, because MSYS2's package lacks 7z.sfx, the module that asks for a folder.
# Assumptions: `make win` packs a 7-Zip archive. `make win-installer` packs an NSIS installer, with NSIS from MSYS2: pacman -S mingw-w64-ucrt-x86_64-nsis
# Constraints: Builds in its own target folder, because other compiler flags would make every `make build` start over.
# Constraints: Fails when Git metadata is missing or several tags point at HEAD.
# Reference: plans/20261227_210151_windows-installer.md
# Reference: plans/20261229_220700_github-actions-releases.md
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$root"

kind=${1:-archive}
sevenzip=${SEVENZIP:-/c/Program Files/7-Zip/7z.exe}
case $kind in
    archive) stem=vcan-rs packer=$sevenzip hint='7-Zip from https://www.7-zip.org, or SEVENZIP set to its 7z.exe' ;;
    installer) stem=vcan-rs-setup packer=makensis hint='NSIS (pacman -S mingw-w64-ucrt-x86_64-nsis)' ;;
    *)
        echo "win.sh: unknown package '$kind'. Use archive or installer" >&2
        exit 1
        ;;
esac

for tool in cargo cygpath "$packer"; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "make win: $tool not found. It needs Windows with Rust, MSYS2 and $hint" >&2
        exit 1
    }
done
name=$(packaging/deb-name.sh "$stem" exe)

# Git Bash running MSYS2's make loses TMP. The linker and makensis would then write to C:\WINDOWS.
TMP=${TMP:-$(cygpath -w /tmp)}
TEMP=$TMP
export TMP TEMP

export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static'
cargo build --release --locked --target-dir target/win

mkdir -p build/win
out=build/win/$name

# One folder with all programs, because they look for each other there.
pack_archive() {
    stage=$(mktemp -d)
    trap 'rm -rf "$stage"' EXIT
    mkdir -p "$stage/vcan-rs/docs/screenshots"
    for folder in applications/*/; do
        cp "target/win/release/$(basename "$folder").exe" "$stage/vcan-rs/"
    done
    cp README.md LICENSE-APACHE LICENSE-MIT "$stage/vcan-rs/"
    cp docs/index.html "$stage/vcan-rs/docs/"
    cp docs/screenshots/*.png "$stage/vcan-rs/docs/screenshots/"
    # 7-Zip would add to an archive that exists.
    rm -f "$out"
    (cd "$stage" && "$sevenzip" a -sfx7z.sfx -mx=9 "$(cygpath -w "$root/$out")" vcan-rs)
}

pack_installer() {
    for folder in applications/*/; do
        program=$(basename "$folder").exe
        grep -qF "\"$program\"" packaging/win.nsi || {
            echo "make win-installer: $program is missing in packaging/win.nsi" >&2
            exit 1
        }
    done
    version=$(tr -d '\r' < Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -n 1)
    makensis -V2 -WX \
        "-DVERSION=$version" \
        "-DBIN_DIR=$(cygpath -w "$root/target/win/release")" \
        "-DROOT=$(cygpath -w "$root")" \
        "-DOUT=$(cygpath -w "$root/$out")" \
        "$(cygpath -w "$root/packaging/win.nsi")"
}

"pack_$kind"
echo "$out"
