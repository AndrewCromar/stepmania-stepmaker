#!/usr/bin/env bash
# Install the finished package, check it and remove it: try-installer.sh linux|windows|mac
# Meant for a throwaway machine: on Windows and Mac it uses the real account.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
dist=$PWD/dist

case $1 in
linux)
  home=$(mktemp -d)
  tar -C "$home" -xzf "$dist/stepmania-stepmaker-linux.tar.gz"
  run() { env -u XDG_DATA_HOME HOME="$home" "$@"; }
  # Twice, because updating installs over an older version.
  run "$home/stepmania-stepmaker-linux/install.sh"
  run "$home/stepmania-stepmaker-linux/install.sh"
  test "$("$home/.local/bin/stepmaker" --version)" = "stepmaker $version"
  entry=$home/.local/share/applications/stepmania-stepmaker.desktop
  test -f "$entry"
  test -f "$home/.local/share/icons/hicolor/512x512/apps/stepmania-stepmaker.png"
  if command -v desktop-file-validate > /dev/null; then desktop-file-validate "$entry"; fi
  run "$home/.local/lib/stepmania-stepmaker/install.sh" --uninstall
  test -z "$(find "$home/.local" -name '*stepmaker*')"
  rm -r "$home"
  ;;
windows)
  setup=$dist/stepmania-stepmaker-windows-setup.exe
  place=$(cygpath "$LOCALAPPDATA")/Programs/Stepmaker
  entry=$(cygpath "$APPDATA")/Microsoft/Windows/Start\ Menu/Programs/Stepmaker.lnk
  export MSYS_NO_PATHCONV=1
  for _ in first update; do
    "$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
    test "$("$place/stepmaker.exe" --version | tr -d '\r')" = "stepmaker $version"
    test -f "$entry"
  done
  taskkill /F /IM stepmania-stepmaker.exe || true
  "$place/unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
  # The uninstaller finishes in the background.
  for _ in $(seq 30); do [ -e "$place/stepmaker.exe" ] || break; sleep 1; done
  test ! -e "$place/stepmaker.exe"
  test ! -e "$entry"
  ;;
mac)
  STEPMAKER_PACKAGE=$dist/stepmania-stepmaker-mac.dmg \
    cargo test --release --locked -p stepmaker --lib installs_a_package -- --ignored
  disk=$(mktemp -d)
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$disk" "$dist/stepmania-stepmaker-mac.dmg"
  test "$("$disk/Stepmaker.app/Contents/MacOS/stepmaker" --version)" = "stepmaker $version"
  codesign --verify --strict "$disk/Stepmaker.app"
  test -L "$disk/Applications"
  hdiutil detach -quiet "$disk"
  ;;
esac
echo "The $1 installer works."
