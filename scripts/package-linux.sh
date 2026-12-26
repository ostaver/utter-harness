#!/usr/bin/env bash
# Packages a compiled Utter Harness Linux binary into a portable `.tar.gz`
# with an icon, `.desktop` launcher, optional user-local `install.sh`, and SHA-256 checksums.
#
# Usage:
#   bash scripts/package-linux.sh --bin target/release/utter-harness --out dist --arch x86_64
set -euo pipefail

BIN_PATH="target/release/utter-harness"
OUT_DIR="dist"
ARCH="x86_64"
VERSION=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin)
            BIN_PATH="${2:?missing path after --bin}"
            shift 2
            ;;
        --out)
            OUT_DIR="${2:?missing path after --out}"
            shift 2
            ;;
        --arch)
            ARCH="${2:?missing value after --arch}"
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

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

if [[ "$BIN_PATH" != /* ]]; then
    BIN_PATH="$REPO_ROOT/$BIN_PATH"
fi
if [[ ! -f "$BIN_PATH" ]]; then
    echo "Binary not found: $BIN_PATH" >&2
    exit 1
fi

if [[ -z "$VERSION" ]]; then
    VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$REPO_ROOT/Cargo.toml")"
fi
if [[ -z "$VERSION" ]]; then
    echo "Could not determine package version from Cargo.toml." >&2
    exit 1
fi

BASE_NAME="Utter-Harness-${VERSION}-linux-${ARCH}"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/utter-linux-pkg.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

STAGE_DIR="$WORK_DIR/$BASE_NAME"
mkdir -p "$STAGE_DIR" "$OUT_DIR"

cp "$BIN_PATH" "$STAGE_DIR/utter-harness"
cp "$REPO_ROOT/assets/chat-start-suggestions.json" "$STAGE_DIR/"
chmod 755 "$STAGE_DIR/utter-harness"
cp "$REPO_ROOT/assets/system/apple-touch-icon.png" "$STAGE_DIR/utter-harness.png"
cp "$REPO_ROOT/LICENSE" "$STAGE_DIR/LICENSE"
cp "$REPO_ROOT/assets/system/fonts/OFL-Inter.txt" "$STAGE_DIR/OFL-Inter.txt"
cp "$REPO_ROOT/assets/system/fonts/OFL-JetBrainsMono.txt" "$STAGE_DIR/OFL-JetBrainsMono.txt"

cat > "$STAGE_DIR/utter-harness.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Utter Harness
Comment=Native AI chat and agent harness
Exec=utter-harness
Icon=utter-harness
Terminal=false
Categories=Utility;Development;
StartupWMClass=utter-harness
EOF

cat > "$STAGE_DIR/install.sh" <<'EOF'
#!/usr/bin/env bash
# Installs Utter Harness for the current user under ~/.local.
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"

install -Dm755 "$DIR/utter-harness" "$BIN_DIR/utter-harness"
install -Dm644 -t "$DATA_DIR/utter-harness" "$DIR/chat-start-suggestions.json"
install -Dm644 "$DIR/utter-harness.png" "$DATA_DIR/icons/hicolor/256x256/apps/utter-harness.png"
install -Dm644 "$DIR/utter-harness.desktop" "$DATA_DIR/applications/utter-harness.desktop"
install -Dm644 "$DIR/LICENSE" "$DATA_DIR/licenses/utter-harness/LICENSE"
install -Dm644 "$DIR/OFL-Inter.txt" "$DATA_DIR/licenses/utter-harness/OFL-Inter.txt"
install -Dm644 "$DIR/OFL-JetBrainsMono.txt" "$DATA_DIR/licenses/utter-harness/OFL-JetBrainsMono.txt"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DATA_DIR/applications" || true
fi

echo "Installed to $BIN_DIR/utter-harness"
echo "Make sure $BIN_DIR is in your PATH, or launch Utter Harness from your app menu."
EOF
chmod 755 "$STAGE_DIR/install.sh"

cat > "$STAGE_DIR/README.txt" <<'EOF'
Utter Harness — Linux Portable Package
======================================

Quick start:
  ./utter-harness

Optional desktop menu install (for current user under ~/.local):
  ./install.sh

Requirements:
  - A running Wayland or X11 desktop session with Vulkan drivers
  - Standard desktop libraries (fontconfig, xkbcommon, Wayland/XCB, OpenSSL)
  - Built on Ubuntu 24.04 (glibc 2.39+)

On first launch, click "Sign in with ChatGPT" to use your ChatGPT Plus/Pro
plan directly, or switch to "API Key" for OpenAI, Mistral, OpenRouter,
Ollama, or any OpenAI-compatible endpoint.
EOF

TAR_PATH="$OUT_DIR/${BASE_NAME}.tar.gz"
rm -f "$TAR_PATH"
tar -C "$WORK_DIR" -czf "$TAR_PATH" "$BASE_NAME"

(
    cd "$OUT_DIR"
    sha256sum "${BASE_NAME}.tar.gz" > "${BASE_NAME}-SHA256SUMS.txt"
)

echo "Packaged:"
ls -lh "$OUT_DIR/${BASE_NAME}"*
