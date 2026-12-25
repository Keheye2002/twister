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
  export HOMEBREW_NO_AUTO_UPDATE=1
  echo "==> Installing Rust iOS targets..."
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  echo "==> Initializing Tauri iOS project..."
  pnpm tauri ios init
  IOS_PLIST="$APP_DIR/src-tauri/gen/apple/twister-app_iOS/Info.plist"
  if [[ -f "$IOS_PLIST" ]]; then
    echo "==> Patching iOS Info.plist with Local Network & Bonjour permissions..."
    python3 - "$IOS_PLIST" <<'PY'
import sys, pathlib
path = pathlib.Path(sys.argv[1])
xml = path.read_text(encoding="utf-8")
block = """\t<key>NSLocalNetworkUsageDescription</key>
\t<string>Twister 需要访问局域网以通过 mDNS 和 UDP 广播自动发现并观看同一网络中的直播间。</string>
\t<key>NSBonjourServices</key>
\t<array>
\t\t<string>_twister._tcp</string>
\t</array>
\t<key>NSAppTransportSecurity</key>
\t<dict>
\t\t<key>NSAllowsLocalNetworking</key>
\t\t<true/>
\t</dict>
"""
if "NSLocalNetworkUsageDescription" not in xml:
    xml = xml.replace("</dict>\n</plist>", block + "</dict>\n</plist>", 1)
    path.write_text(xml, encoding="utf-8")
PY
  fi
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
