#!/bin/sh
# Makes what customers get, for Linux and Windows, in “dist”. Runs on Linux and needs mingw-w64, zip, Python and,
# for the Windows installer, nsis.
set -eu

cd "$(dirname "$0")/.."
root=$PWD
built=$(realpath -m "${CARGO_TARGET_DIR:-target}")
windows=x86_64-pc-windows-gnu
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)

# Error messages would otherwise show customers the folders of whoever built this.
export RUSTFLAGS="--remap-path-prefix=$HOME=/build"
export CFLAGS="-ffile-prefix-map=$HOME=/build" CXXFLAGS="-ffile-prefix-map=$HOME=/build"

rm -rf dist/linux dist/windows "dist/TuxBox-$version-windows-x86_64.zip"
mkdir -p dist/linux/TuxBox dist/windows/TuxBox
cargo build --release --locked -p tuxbox
cargo build --release --locked -p tuxbox --target $windows
{ cat THIRD-PARTY.md; echo; python3 packaging/licenses.py; } >dist/THIRD-PARTY.txt

cd "$root/dist/linux"
cp "$built/release/tuxbox" "$root"/LICENSE "$root"/dist/THIRD-PARTY.txt "$root"/packaging/install.sh \
    "$root"/packaging/io.github.tuxbox.TuxBox.* TuxBox
tar --owner=root:0 --group=root:0 -czf "../TuxBox-$version-linux-x86_64.tar.gz" TuxBox

cd "$root/dist/windows"
cp "$built/$windows/release/tuxbox.exe" TuxBox
rustc --edition 2024 -O -C strip=symbols "$RUSTFLAGS" --target $windows -o TuxBox/tuxbox.com "$root/packaging/windows/console.rs"
# With the line endings and the mark for UTF-8 that Windows and the installer look for.
sed '1s/^/\xef\xbb\xbf/; s/$/\r/' "$root/LICENSE" >TuxBox/LICENSE.txt
sed '1s/^/\xef\xbb\xbf/; s/$/\r/' "$root/dist/THIRD-PARTY.txt" >TuxBox/THIRD-PARTY.txt
zip -qr "../TuxBox-$version-windows-x86_64.zip" TuxBox

cd "$root"
if command -v makensis >/dev/null; then
    makensis -V2 -INPUTCHARSET UTF8 -DVERSION="$version" packaging/windows/installer.nsi
else
    echo "The Windows installer was left out, because nsis isn’t installed"
fi
rm -r dist/linux dist/windows dist/THIRD-PARTY.txt
ls -lh dist
