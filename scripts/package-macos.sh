#!/usr/bin/env bash
# Packages a compiled Utter Harness macOS binary (single-arch or Universal)
# into a signed `Utter Harness.app` bundle, a `.dmg` disk image, and a `.zip`.
#
# Usage:
#   scripts/package-macos.sh --arm64 target/aarch64-apple-darwin/release/utter-harness \
#                            --x86_64 target/x86_64-apple-darwin/release/utter-harness \
#                            --out dist
#   scripts/package-macos.sh --arm64 target/release/utter-harness --out dist
set -euo pipefail

APP_NAME="Utter Harness"
BIN_NAME="utter-harness"
BUNDLE_ID="com.ostaver.utter-harness"
MIN_MACOS="13.0"

ARM64_BIN=""
X86_64_BIN=""
OUT_DIR="dist"
VERSION=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arm64)
            ARM64_BIN="${2:?missing path after --arm64}"
            shift 2
            ;;
        --x86_64)
            X86_64_BIN="${2:?missing path after --x86_64}"
            shift 2
            ;;
        --out)
            OUT_DIR="${2:?missing path after --out}"
            shift 2
            ;;
        --version)
            VERSION="${2:?missing value after --version}"
            shift 2
            ;;
        *)
            echo "Unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "$ARM64_BIN" && -z "$X86_64_BIN" ]]; then
    echo "Provide at least one of --arm64 <path> or --x86_64 <path>." >&2
    exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

if [[ -z "$VERSION" ]]; then
    VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$REPO_ROOT/Cargo.toml")"
fi
if [[ -z "$VERSION" ]]; then
    echo "Could not determine package version from Cargo.toml." >&2
    exit 1
fi

if [[ -n "$ARM64_BIN" && -n "$X86_64_BIN" ]]; then
    ARCH_LABEL="universal"
elif [[ -n "$ARM64_BIN" ]]; then
    ARCH_LABEL="arm64"
else
    ARCH_LABEL="x86_64"
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/utter-pkg.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

APP_DIR="$WORK_DIR/$APP_NAME.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR" "$OUT_DIR"

# 1. Assemble binary (single-arch or Universal via lipo).
TARGET_BIN="$MACOS_DIR/$BIN_NAME"
if [[ -n "$ARM64_BIN" && -n "$X86_64_BIN" ]]; then
    lipo -create -output "$TARGET_BIN" "$ARM64_BIN" "$X86_64_BIN"
elif [[ -n "$ARM64_BIN" ]]; then
    cp "$ARM64_BIN" "$TARGET_BIN"
else
    cp "$X86_64_BIN" "$TARGET_BIN"
fi
chmod +x "$TARGET_BIN"
file "$TARGET_BIN"

# 2. Generate AppIcon.icns from assets/system/apple-touch-icon.png and copy license notices.
ICON_SRC="$REPO_ROOT/assets/system/apple-touch-icon.png"
ICONSET_DIR="$WORK_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"
for sz in 16 32 128 256 512; do
    double=$((sz * 2))
    sips -z "$sz" "$sz" "$ICON_SRC" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null
    sips -z "$double" "$double" "$ICON_SRC" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET_DIR" -o "$RESOURCES_DIR/AppIcon.icns"

mkdir -p "$RESOURCES_DIR/licenses"
cp "$REPO_ROOT/assets/chat-start-suggestions.json" "$RESOURCES_DIR/"
cp "$REPO_ROOT/LICENSE" "$RESOURCES_DIR/licenses/LICENSE"
cp "$REPO_ROOT/assets/system/fonts/OFL-Inter.txt" "$RESOURCES_DIR/licenses/OFL-Inter.txt"
cp "$REPO_ROOT/assets/system/fonts/OFL-JetBrainsMono.txt" "$RESOURCES_DIR/licenses/OFL-JetBrainsMono.txt"

# 3. Write Info.plist.
cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>${BIN_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key>
    <string>${MIN_MACOS}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>© OSTAVER</string>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
EOF

# 4. Sign the .app bundle (Developer ID if configured, otherwise ad-hoc so
#    Apple Silicon accepts the Mach-O signature cleanly).
if [[ -n "${APPLE_SIGN_IDENTITY:-}" ]]; then
    codesign --force --deep --options runtime --timestamp \
        --sign "$APPLE_SIGN_IDENTITY" "$APP_DIR"
else
    codesign --force --deep --sign - "$APP_DIR"
fi
codesign --verify --deep --strict --verbose=2 "$APP_DIR"

# 5. Build .zip (preserves resource forks & code signatures cleanly).
BASE_NAME="Utter-Harness-${VERSION}-macos-${ARCH_LABEL}"
ZIP_PATH="$OUT_DIR/${BASE_NAME}.zip"
rm -f "$ZIP_PATH"
ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$ZIP_PATH"

# 6. Build .dmg with Applications shortcut (plus first-launch note when ad-hoc signed).
DMG_STAGE="$WORK_DIR/dmg-stage"
mkdir -p "$DMG_STAGE"
cp -R "$APP_DIR" "$DMG_STAGE/"
ln -s /Applications "$DMG_STAGE/Applications"

if [[ -z "${APPLE_SIGN_IDENTITY:-}" ]]; then
    cat > "$DMG_STAGE/How to Open.txt" <<'EOF'
Utter Harness — First-Time Install on macOS
===========================================

1. Drag "Utter Harness" into the "Applications" folder.
2. Open Applications and double-click "Utter Harness".
3. Because this build is not notarized with Apple yet, macOS will show:
   "Apple could not verify Utter Harness..."
   Click "Done".
4. Open System Settings -> Privacy & Security, scroll to the bottom,
   and click "Open Anyway" (enter your Mac password once).

After that, Utter Harness opens normally every time.

On first launch, click "Sign in with ChatGPT" to use your ChatGPT Plus/Pro
plan directly, or switch to "API Key" (Settings via Cmd+, -> Providers) for
OpenAI, Mistral, OpenRouter, Ollama, or any OpenAI-compatible endpoint.
EOF
fi

DMG_PATH="$OUT_DIR/${BASE_NAME}.dmg"
rm -f "$DMG_PATH"
hdiutil create \
    -volname "$APP_NAME" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH"

if [[ -n "${APPLE_SIGN_IDENTITY:-}" ]]; then
    codesign --force --timestamp --sign "$APPLE_SIGN_IDENTITY" "$DMG_PATH"
fi

# 7. Write SHA-256 checksums.
(
    cd "$OUT_DIR"
    shasum -a 256 "${BASE_NAME}.dmg" "${BASE_NAME}.zip" > "${BASE_NAME}-SHA256SUMS.txt"
)

echo "Packaged:"
ls -lh "$OUT_DIR/${BASE_NAME}"*
