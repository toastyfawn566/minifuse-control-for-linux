#!/bin/sh
# Build MiniFuse-Control-x86_64.AppImage from the release binary.
set -eu
cd "$(dirname "$0")/.."
ROOT=$(pwd)
BIN=${1:-$ROOT/target/release/minifuse-control}
if [ ! -x "$BIN" ]; then
  echo "Build the release binary first: cargo build --release" >&2
  exit 1
fi

APP=$ROOT/AppDir
rm -rf "$APP"
mkdir -p "$APP/usr/bin" "$APP/usr/lib/minifuse-control" "$APP/usr/share/applications"
cp "$BIN" "$APP/usr/bin/minifuse-control"
cp "$ROOT/kmod/install-helper.sh" "$ROOT/kmod/minifuse_cmd.c" "$ROOT/kmod/Makefile" \
  "$ROOT/kmod/dkms.conf" "$ROOT/kmod/README.md" "$APP/usr/lib/minifuse-control/"
chmod 755 "$APP/usr/lib/minifuse-control/install-helper.sh"
cp /usr/lib/libasound.so.2 "$APP/usr/lib/" 2>/dev/null || cp /usr/lib64/libasound.so.2 "$APP/usr/lib/"
cp "$ROOT/packaging/minifuse-control.desktop" "$APP/minifuse-control.desktop"
cp "$ROOT/packaging/minifuse-control.desktop" "$APP/usr/share/applications/"
cp "$ROOT/packaging/minifuse-control.png" "$APP/minifuse-control.png"
cp "$ROOT/packaging/minifuse-control.png" "$APP/usr/share/icons/hicolor/256x256/apps/minifuse-control.png" 2>/dev/null || {
  mkdir -p "$APP/usr/share/icons/hicolor/256x256/apps"
  cp "$ROOT/packaging/minifuse-control.png" "$APP/usr/share/icons/hicolor/256x256/apps/minifuse-control.png"
}

cat > "$APP/AppRun" << 'EOF'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
export APPDIR="$HERE"
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/minifuse-control" "$@"
EOF
chmod +x "$APP/AppRun" "$APP/usr/bin/minifuse-control"

TOOL=${APPIMAGETOOL:-/tmp/appimagetool-x86_64.AppImage}
if [ ! -x "$TOOL" ]; then
  /usr/bin/curl -L -o "$TOOL" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$TOOL"
fi
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" "$APP" "$ROOT/MiniFuse-Control-x86_64.AppImage"
chmod +x "$ROOT/MiniFuse-Control-x86_64.AppImage"
echo "Wrote $ROOT/MiniFuse-Control-x86_64.AppImage"
