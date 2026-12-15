#!/usr/bin/env bash
# Package Hourglass into .tar.xz, .deb, and .rpm archives for Linux (x86_64 / aarch64).
#
# Usage:
#   ./scripts/package.sh [--version <ver>] [--arch x86_64|aarch64] [--bin-dir <dir>]
#                        [--out-dir <dir>] [--skip-build] [--formats tar,deb,rpm]
#
# Requirements:
#   - tar + xz (for .tar.xz)
#   - nfpm (for .deb and .rpm; https://nfpm.goreleaser.com)
#   - cargo + GTK4/libadwaita/ALSA dev libs (unless --skip-build is passed)

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION=""
ARCH="$(uname -m)"
BIN_DIR=""
OUT_DIR="$ROOT_DIR/dist"
SKIP_BUILD=false
FORMATS="tar,deb,rpm"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)    VERSION="${2#v}"; shift 2 ;;
        --arch)       ARCH="$2"; shift 2 ;;
        --bin-dir)    BIN_DIR="$2"; shift 2 ;;
        --out-dir)    OUT_DIR="$2"; shift 2 ;;
        --skip-build) SKIP_BUILD=true; shift ;;
        --formats)    FORMATS="$2"; shift 2 ;;
        -h|--help)
            sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "package.sh: unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "$VERSION" ]]; then
    VERSION="$(awk -F'"' '/^version *= *"/{print $2; exit}' Cargo.toml)"
fi
VERSION="${VERSION#v}"

case "$ARCH" in
    x86_64|amd64)
        ARCH="x86_64"
        NFPM_ARCH="amd64"
        DEB_ARCH="amd64"
        RPM_ARCH="x86_64"
        ;;
    aarch64|arm64)
        ARCH="aarch64"
        NFPM_ARCH="arm64"
        DEB_ARCH="arm64"
        RPM_ARCH="aarch64"
        ;;
    *)
        echo "package.sh: unsupported architecture '$ARCH' (expected x86_64 or aarch64)" >&2
        exit 2
        ;;
esac

if [[ -z "$BIN_DIR" ]]; then
    BIN_DIR="$ROOT_DIR/target/release"
fi

if [[ "$SKIP_BUILD" == false ]]; then
    echo "==> Building release binaries (hourglass, hourglass-blocker)..."
    cargo build --release --workspace
fi

for bin in hourglass hourglass-blocker; do
    if [[ ! -x "$BIN_DIR/$bin" ]]; then
        echo "package.sh: missing compiled binary: $BIN_DIR/$bin" >&2
        exit 1
    fi
done

mkdir -p "$OUT_DIR"

has_format() {
    [[ ",$FORMATS," == *",$1,"* ]]
}

if has_format "tar"; then
    STAGE_NAME="hourglass-${VERSION}-linux-${ARCH}"
    STAGE_DIR="$(mktemp -d)"
    trap 'rm -rf "$STAGE_DIR"' EXIT

    PKG_ROOT="$STAGE_DIR/$STAGE_NAME"
    mkdir -p \
        "$PKG_ROOT/bin" \
        "$PKG_ROOT/share/applications" \
        "$PKG_ROOT/share/icons/hicolor/scalable/apps" \
        "$PKG_ROOT/share/icons/hicolor/scalable/actions" \
        "$PKG_ROOT/share/doc/hourglass" \
        "$PKG_ROOT/lib/systemd/system"

    install -m755 "$BIN_DIR/hourglass" "$PKG_ROOT/bin/hourglass"
    install -m755 "$BIN_DIR/hourglass-blocker" "$PKG_ROOT/bin/hourglass-blocker"
    install -m644 data/dev.hourglass.Hourglass.desktop \
        "$PKG_ROOT/share/applications/dev.hourglass.Hourglass.desktop"
    install -m644 data/icons/hourglass.svg data/icons/hourglass-break.svg \
        "$PKG_ROOT/share/icons/hicolor/scalable/apps/"
    install -m644 data/icons/hg-*.svg data/icons/hourglass-stats-symbolic.svg \
        "$PKG_ROOT/share/icons/hicolor/scalable/actions/"
    install -m644 packaging/hourglass-blocker.service \
        "$PKG_ROOT/lib/systemd/system/hourglass-blocker.service"
    [[ -f README.md ]] && install -m644 README.md "$PKG_ROOT/share/doc/hourglass/README.md"

    cat > "$PKG_ROOT/install.sh" <<'EOF'
#!/usr/bin/env sh
# Install Hourglass from the extracted tarball into PREFIX (default: ~/.local).
set -eu
DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

install -Dm755 "$DIR/bin/hourglass" "$PREFIX/bin/hourglass"
install -Dm644 "$DIR/share/applications/dev.hourglass.Hourglass.desktop" \
    "$PREFIX/share/applications/dev.hourglass.Hourglass.desktop"
for f in "$DIR"/share/icons/hicolor/scalable/apps/*.svg; do
    install -Dm644 "$f" "$PREFIX/share/icons/hicolor/scalable/apps/$(basename "$f")"
done
for f in "$DIR"/share/icons/hicolor/scalable/actions/*.svg; do
    install -Dm644 "$f" "$PREFIX/share/icons/hicolor/scalable/actions/$(basename "$f")"
done
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi
echo "Installed Hourglass to $PREFIX"
echo "Optional: to install the root website blocker helper, run:"
echo "  sudo install -Dm755 \"$DIR/bin/hourglass-blocker\" /usr/bin/hourglass-blocker"
echo "  sudo install -Dm644 \"$DIR/lib/systemd/system/hourglass-blocker.service\" /etc/systemd/system/hourglass-blocker.service"
echo "  sudo systemctl daemon-reload && sudo systemctl enable --now hourglass-blocker.service"
EOF
    chmod 755 "$PKG_ROOT/install.sh"

    TAR_OUT="$OUT_DIR/${STAGE_NAME}.tar.xz"
    echo "==> Creating $TAR_OUT"
    tar -C "$STAGE_DIR" -cJf "$TAR_OUT" "$STAGE_NAME"
    rm -rf "$STAGE_DIR"
    trap - EXIT
fi

if has_format "deb" || has_format "rpm"; then
    if ! command -v nfpm >/dev/null 2>&1; then
        echo "package.sh: 'nfpm' is required to build .deb and .rpm packages." >&2
        echo "Install from https://nfpm.goreleaser.com/install/ or pass --formats tar" >&2
        exit 1
    fi

    NFPM_CFG="$(mktemp "$ROOT_DIR/.nfpm-XXXXXX.yaml")"
    trap 'rm -f "$NFPM_CFG"' EXIT
    sed \
        -e "s|\${VERSION}|${VERSION}|g" \
        -e "s|\${NFPM_ARCH}|${NFPM_ARCH}|g" \
        -e "s|\${BIN_DIR}|${BIN_DIR}|g" \
        packaging/nfpm.yaml > "$NFPM_CFG"

    if has_format "deb"; then
        DEB_OUT="$OUT_DIR/hourglass_${VERSION}_${DEB_ARCH}.deb"
        echo "==> Creating $DEB_OUT"
        nfpm package --config "$NFPM_CFG" --packager deb --target "$DEB_OUT"
    fi

    if has_format "rpm"; then
        RPM_OUT="$OUT_DIR/hourglass-${VERSION}-1.${RPM_ARCH}.rpm"
        echo "==> Creating $RPM_OUT"
        nfpm package --config "$NFPM_CFG" --packager rpm --target "$RPM_OUT"
    fi

    rm -f "$NFPM_CFG"
    trap - EXIT
fi

(
    cd "$OUT_DIR"
    shopt -s nullglob
    files=(hourglass*.tar.xz hourglass*.deb hourglass*.rpm)
    if [[ ${#files[@]} -gt 0 ]]; then
        sha256sum "${files[@]}" > SHA256SUMS.txt
    fi
)

echo "==> Artifacts written to $OUT_DIR:"
ls -lh "$OUT_DIR"
