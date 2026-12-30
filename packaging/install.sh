#!/bin/sh
# Installs TuxBox for the current user. Remove it again with “./install.sh --uninstall”.
set -eu

id=io.github.henriqfranco.TuxBox
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
icon="$share/icons/hicolor/512x512/apps/$id.png"
# Version 0.1.0 came with this one, and desktops could prefer it.
old_icon="$share/icons/hicolor/scalable/apps/$id.svg"
cd "$(dirname "$0")"

if [ "${1:-}" = --uninstall ]; then
    rm -f "$bin/tuxbox" "$share/applications/$id.desktop" "$icon" "$old_icon" \
        "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$id.desktop"
    echo "Removed. Settings, models and yt-dlp are still in ${XDG_CONFIG_HOME:-$HOME/.config}/tuxbox and $share/tuxbox."
    exit
fi

# Next to this script in the download. In the source code, it has to be built first.
program=tuxbox
if [ ! -f "$program" ]; then
    (cd .. && cargo build --release --locked)
    program=../target/release/tuxbox
fi
install -D -m 755 "$program" "$bin/tuxbox"
install -D -m 644 "$id.png" "$icon"
rm -f "$old_icon"
mkdir -p "$share/applications"
# The full path, because desktops don't always look in ~/.local/bin.
sed "s|^Exec=tuxbox|Exec=\"$bin/tuxbox\"|" "$id.desktop" >"$share/applications/$id.desktop"
update-desktop-database "$share/applications" 2>/dev/null || true
echo "Installed $bin/tuxbox"
echo "If TuxBox is running, press Ctrl+Q in its window and open it again to get this version."
