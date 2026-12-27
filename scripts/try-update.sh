#!/usr/bin/env bash
# Install the finished package and have the app replace itself with the newest
# release, as its Update button does: try-update.sh linux|windows|mac
# Meant for a throwaway machine: on Windows it uses the real account.
set -euo pipefail
cd "$(dirname "$0")/.."
dist=$PWD/dist
home=$(mktemp -d)

case $1 in
linux)
  tar -C "$home" -xzf "$dist/stepmania-stepmaker-linux.tar.gz"
  env -u XDG_DATA_HOME HOME="$home" "$home/stepmania-stepmaker-linux/install.sh"
  place=$home/.local/lib/stepmania-stepmaker
  program=$place/stepmaker
  ;;
windows)
  MSYS_NO_PATHCONV=1 "$dist/stepmania-stepmaker-windows-setup.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
  place=$LOCALAPPDATA\\Programs\\Stepmaker
  program=$(cygpath "$place")/stepmaker.exe
  ;;
mac)
  disk=$(mktemp -d)
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$disk" "$dist/stepmania-stepmaker-mac.dmg"
  place=$home/Stepmaker.app
  ditto "$disk/Stepmaker.app" "$place"
  hdiutil detach -quiet "$disk"
  program=$place/Contents/MacOS/stepmaker
  ;;
esac
"$program" --version

# Built with the real home, but run with the one that has the app.
test=$(cargo test --release --locked -p stepmaker --lib --no-run --message-format=json \
  | grep '"profile".*"test":true' | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)
test=${test//\\\\/\/}
export STEPMAKER_PLACE=$place TMPDIR=$home
[ "$1" = windows ] && TMP=$(cygpath -w "$home") && TEMP=$TMP && export TMP TEMP
for try in 1 2 3 4; do
  if [ "$1" = linux ]; then
    env -u XDG_DATA_HOME HOME="$home" "$test" installs_a_release --ignored && break
  else
    "$test" installs_a_release --ignored && break
  fi
  # GitHub only answers so many questions from machines that share an address.
  [ "$try" -lt 4 ] || exit 1
  sleep 60
done

# The Windows installer goes on after the app has closed.
version=$(cat "$home/stepmaker-updated-to")
for _ in $(seq 60); do
  now=$("$program" --version 2> /dev/null | tr -d '\r' || true)
  [ "$now" != "stepmaker $version" ] || break
  sleep 1
done
echo "Now it's $now, and it should be stepmaker $version."
test "$now" = "stepmaker $version"
