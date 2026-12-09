#!/bin/sh
set -eu
if [ "$(id -u)" = 0 ]; then
    echo 'Install as your regular Steam Frame user, not as root.' >&2
    exit 1
fi
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
app=$HOME/.local/opt/steamframe-twitchchat
apps=${XDG_DATA_HOME:-"$HOME/.local/share"}/applications
# The desktop Exec grammar treats these characters specially; don't emit an
# ambiguous entry if the bundle is installed in an unusual home directory.
case "$app" in
    *[!a-zA-Z0-9_./\ -]*) echo 'Unsupported characters in home directory path.' >&2; exit 1 ;;
esac
for f in launch.sh steamframe-twitchchat libopenvr_api.so twitchchat.vrmanifest; do
    test -f "$here/$f" || { echo "Missing bundle file: $f" >&2; exit 1; }
done
mkdir -p -- "$app" "$apps"
if [ "$here" != "$app" ]; then
    install -m 755 -- "$here/steamframe-twitchchat" "$here/launch.sh" "$app/"
    install -m 644 -- "$here/libopenvr_api.so" "$here/twitchchat.vrmanifest" "$app/"
    if [ -d "$here/licenses" ]; then
        mkdir -p -- "$app/licenses"
        cp -R -- "$here/licenses/." "$app/licenses/"
    fi
fi
entry=$(mktemp "$apps/.steamframe-twitchchat.XXXXXX")
trap 'rm -f -- "$entry"' EXIT
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Twitch Chat
Comment=Read Twitch chat on your SteamVR controller
Exec="$app/launch.sh" --desktop
Icon=chat
Terminal=false
Categories=Utility;
StartupNotify=false
X-KDE-RunOnDiscreteGpu=false
DESKTOP
chmod 644 "$entry"
mv -f -- "$entry" "$apps/steamframe-twitchchat.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$apps" >/dev/null 2>&1 || true
fi
printf 'Installed in %s\nWith SteamVR running, use Dashboard → + → Twitch Chat, or run:\n  "%s/launch.sh"\n' "$app" "$app"
