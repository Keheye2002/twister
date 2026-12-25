#!/usr/bin/env bash
set -euo pipefail

# Twister Tauri v2 Mobile Setup Helper (iOS & Android)
# Usage:
#   ./scripts/setup-mobile.sh ios
#   ./scripts/setup-mobile.sh android

TARGET="${1:-}"
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="$ROOT_DIR/apps/twister-app"

if [[ "$TARGET" != "ios" && "$TARGET" != "android" ]]; then
  echo "Usage: $0 <ios|android>"
  exit 1
fi

cd "$APP_DIR"

if [[ "$TARGET" == "ios" ]]; then
  echo "==> Installing Rust iOS targets..."
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  echo "==> Initializing Tauri iOS project (merges src-tauri/Info.ios.plist)..."
  pnpm tauri ios init
  echo "✅ iOS project initialized! Run 'cd apps/twister-app && pnpm tauri ios dev' to launch."
else
  echo "==> Installing Rust Android targets..."
  rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
  echo "==> Initializing Tauri Android project..."
  pnpm tauri android init

  MANIFEST="$APP_DIR/src-tauri/gen/android/app/src/main/AndroidManifest.xml"
  if [[ -f "$MANIFEST" ]]; then
    echo "==> Patching AndroidManifest.xml with LAN multicast & cleartext permissions..."
    python3 - "$MANIFEST" <<'PY'
import sys, pathlib
path = pathlib.Path(sys.argv[1])
xml = path.read_text(encoding="utf-8")
perms = [
    '<uses-permission android:name="android.permission.ACCESS_WIFI_STATE" />',
    '<uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />',
    '<uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />',
]
for p in perms:
    if p not in xml:
        xml = xml.replace("<application", f"    {p}\n    <application", 1)
if 'android:usesCleartextTraffic' not in xml:
    xml = xml.replace("<application", '<application\n        android:usesCleartextTraffic="true"', 1)
path.write_text(xml, encoding="utf-8")
PY
  fi
  echo "✅ Android project initialized! Run 'cd apps/twister-app && pnpm tauri android dev' to launch."
fi
