#!/usr/bin/env bash
# Build & package Slate Studio (GPUI + Apple Metal) as a native macOS `.app` bundle.
#
# Run on macOS (Apple Silicon or Intel):
#   ./scripts/build-macos-app.sh
#
# Output:
#   target/macos/Slate Studio.app

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

if [ "$(uname -s)" != "Darwin" ]; then
    echo "build-macos-app: note — running on $(uname -s); packaging requires macOS (Darwin)." >&2
    exit 1
fi

echo "==> Building release binary slate-studio (GPUI + Apple Metal)..."
cargo build --release -p slate-desktop --bin slate-studio

APP_DIR="${REPO_ROOT}/target/macos/Slate Studio.app"
CONTENTS="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS}/MacOS"
RESOURCES_DIR="${CONTENTS}/Resources"

rm -rf "${APP_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

cp "${REPO_ROOT}/target/release/slate-studio" "${MACOS_DIR}/slate-studio"
chmod +x "${MACOS_DIR}/slate-studio"
if [ -d "${REPO_ROOT}/skills" ]; then
    cp -R "${REPO_ROOT}/skills" "${RESOURCES_DIR}/skills"
fi
mkdir -p "${RESOURCES_DIR}/viewer/papercraft" "${RESOURCES_DIR}/viewer/slate-studio"
cp -R "${REPO_ROOT}/viewer/papercraft/studio" "${RESOURCES_DIR}/viewer/papercraft/studio"
cp -R "${REPO_ROOT}/viewer/papercraft/tools" "${RESOURCES_DIR}/viewer/papercraft/tools"
for f in "${REPO_ROOT}"/viewer/slate-studio/*.mjs; do
    base="$(basename "$f")"
    case "$base" in
        studio-ui.mjs|*.test.mjs) continue ;;
        *) cp "$f" "${RESOURCES_DIR}/viewer/slate-studio/${base}" ;;
    esac
done

cat > "${CONTENTS}/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Slate Studio</string>
    <key>CFBundleExecutable</key>
    <string>slate-studio</string>
    <key>CFBundleIdentifier</key>
    <string>com.slate.studio.macos</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Slate Studio</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <false/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
PLIST

echo "==> Packaged native macOS Metal app at:"
echo "    ${APP_DIR}"
echo "==> Launch with: open \"${APP_DIR}\""
