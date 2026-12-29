#!/bin/sh
# Installs TuxBox for the current user. Remove it again with “./install.sh --uninstall”.
set -eu

id=io.github.henriqfranco.TuxBox
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
cd "$(dirname "$0")"

if [ "${1:-}" = --uninstall ]; then
    rm -f "$bin/tuxbox" "$share/applications/$id.desktop" "$share/icons/hicolor/scalable/apps/$id.svg" \
        "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$id.desktop"
    echo "Removed. Settings and models are still in ${XDG_CONFIG_HOME:-$HOME/.config}/tuxbox and $share/tuxbox."
    exit
fi

# Next to this script in the download. In the source code, it has to be built first.
program=tuxbox
if [ ! -f "$program" ]; then
    (cd .. && cargo build --release --locked)
    program=../target/release/tuxbox
fi
install -D -m 755 "$program" "$bin/tuxbox"
install -D -m 644 "$id.svg" "$share/icons/hicolor/scalable/apps/$id.svg"
mkdir -p "$share/applications"
# The full path, because desktops don't always look in ~/.local/bin.
sed "s|^Exec=tuxbox|Exec=\"$bin/tuxbox\"|" "$id.desktop" >"$share/applications/$id.desktop"
update-desktop-database "$share/applications" 2>/dev/null || true
echo "Installed $bin/tuxbox"
