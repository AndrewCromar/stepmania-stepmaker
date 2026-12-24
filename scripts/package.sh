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
  cp target/release/{stepmania-stepmaker,stepmaker} packaging/install.sh assets/icon.png "dist/$name/"
  tar -C dist -czf "dist/$name.tar.gz" "$name"
  ;;
windows)
  cp target/release/{stepmania-stepmaker,stepmaker}.exe "dist/$name/"
  (cd dist && 7z a -bso0 "$name.zip" "$name")
  # Without this, Git's shell mistakes the options for file names.
  MSYS_NO_PATHCONV=1 "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" /Q "/DVersion=$version" packaging/windows.iss
  ;;
mac)
  app="dist/$name/Stepmaker.app/Contents"
  mkdir -p "$app/MacOS" "$app/Resources"
  cp target/release/{stepmania-stepmaker,stepmaker} "$app/MacOS/"
  icons=$(mktemp -d)/icon.iconset
  mkdir "$icons"
  for size in 16 32 128 256; do
    sips -z $size $size assets/icon.png --out "$icons/icon_${size}x$size.png" > /dev/null
    sips -z $((size * 2)) $((size * 2)) assets/icon.png --out "$icons/icon_${size}x$size@2x.png" > /dev/null
  done
  iconutil -c icns "$icons" -o "$app/Resources/icon.icns"
  cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Stepmaker</string>
  <key>CFBundleIdentifier</key><string>io.github.andrewcromar.stepmania-stepmaker</string>
  <key>CFBundleExecutable</key><string>stepmania-stepmaker</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
  codesign --force --sign - "$app/MacOS/stepmaker"
  codesign --force --sign - "dist/$name/Stepmaker.app"
  # Opening the disk image shows the app next to the folder to drag it to.
  ln -s /Applications "dist/$name/Applications"
  # Making a disk image fails now and then while macOS is busy scanning it.
  for try in 1 2 3 4 5; do
    hdiutil create -quiet -volname Stepmaker -srcfolder "dist/$name" -format UDZO -ov "dist/$name.dmg" && break
    [ "$try" -lt 5 ] && sleep 5
  done
  ;;
esac
rm -r "dist/$name"
