#!/usr/bin/env bash
# Pack the built programs for download: package.sh linux|windows|mac
set -euo pipefail
cd "$(dirname "$0")/.."

system=$1
name=stepmania-stepmaker-$system
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp LICENSE "dist/$name/LICENSE.txt"
python3 scripts/licenses.py > "dist/$name/THIRD-PARTY-LICENSES.txt"

case $system in
linux)
  cp target/release/{stepmania-stepmaker,stepmaker} "dist/$name/"
  tar -C dist -czf "dist/$name.tar.gz" "$name"
  ;;
windows)
  cp target/release/{stepmania-stepmaker,stepmaker}.exe "dist/$name/"
  (cd dist && 7z a -bso0 "$name.zip" "$name")
  ;;
mac)
  app="dist/$name/Stepmaker.app/Contents"
  mkdir -p "$app/MacOS"
  cp target/release/stepmania-stepmaker "$app/MacOS/"
  cp target/release/stepmaker "dist/$name/"
  cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Stepmaker</string>
  <key>CFBundleIdentifier</key><string>io.github.andrewcromar.stepmania-stepmaker</string>
  <key>CFBundleExecutable</key><string>stepmania-stepmaker</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
  codesign --force --sign - "dist/$name/Stepmaker.app"
  ditto -c -k --keepParent "dist/$name" "dist/$name.zip"
  ;;
esac
rm -r "dist/$name"
