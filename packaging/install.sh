#!/bin/sh
# Install Stepmaker for the current user, or remove it with: ./install.sh --uninstall
set -eu

data=${XDG_DATA_HOME:-$HOME/.local/share}
lib=$HOME/.local/lib/stepmania-stepmaker
bin=$HOME/.local/bin
entry=$data/applications/stepmania-stepmaker.desktop
icon=$data/icons/hicolor/512x512/apps/stepmania-stepmaker.png

refresh() {
    # Not every desktop has these, and most notice by themselves.
    update-desktop-database "$data/applications" 2>/dev/null || true
    gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true
}

if [ "${1:-}" = --uninstall ]; then
    rm -rf "$lib"
    rm -f "$entry" "$icon"
    for name in stepmania-stepmaker stepmaker; do
        if [ "$(readlink "$bin/$name" 2>/dev/null)" = "$lib/$name" ]; then rm "$bin/$name"; fi
    done
    refresh
    echo "Stepmaker was removed. Your songs, settings and backups were left alone."
    exit
fi

cd "$(dirname "$0")"
mkdir -p "$lib" "$bin" "$(dirname "$entry")" "$(dirname "$icon")"
for name in stepmania-stepmaker stepmaker; do
    # Moved into place, so updating works while the app is open.
    cp "$name" "$lib/$name.new"
    chmod 755 "$lib/$name.new"
    mv -f "$lib/$name.new" "$lib/$name"
    if [ -e "$bin/$name" ] && [ ! -L "$bin/$name" ]; then
        echo "Left $bin/$name alone, because something else put it there."
    else
        ln -sfn "$lib/$name" "$bin/$name"
    fi
done
cp install.sh LICENSE.txt THIRD-PARTY-LICENSES.txt "$lib/"
cp icon.png "$icon"
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Stepmaker
Comment=Turn songs into StepMania and Project OutFox dance charts
Exec="$lib/stepmania-stepmaker" %F
Icon=stepmania-stepmaker
Categories=AudioVideo;Audio;
MimeType=audio/mpeg;audio/ogg;audio/flac;audio/x-wav;audio/mp4;
StartupWMClass=stepmania-stepmaker
Terminal=false
DESKTOP
refresh
echo "Stepmaker is installed. Look for it in your start menu."
echo "To remove it: $lib/install.sh --uninstall"
